//! A theme's shader, made ready for the GPU: its code joined to the kit
//! (`kit.wgsl`), checked, and bounded.
//!
//! Themes are shared, so a shader is as untrusted as a scene. It can only
//! compute a color: it may declare no bindings or entry points of its own.
//! And it always ends: every loop also counts down one budget shared by the
//! whole pixel ([`LOOPS`]) and the calls it makes are bounded ([`WORK`]), so
//! no shader can hang the GPU the whole desktop draws with.

use std::fmt::Write as _;

use gentle_core::backdrop_layers::{Declared, Fallback, Param, declared};
use wgpu::naga;

pub const KIT: &str = include_str!("kit.wgsl");

/// Loop turns one pixel may take, over every loop together.
const LOOPS: u32 = 8192;
/// The most statements and expressions one pass through `paint` may come
/// to, following every call.
const WORK: u64 = 60_000;
/// Longer shaders are refused.
pub const MAX_CODE: u64 = 64 << 10;

/// The kit's helpers as a shader calls them. One the shader defines itself
/// (a pasted `hash` or `noise`) is left out, so its own wins.
const HELPERS: &[(&str, &str, &str)] = &[
    ("hash", "p: vec2f", "f32"),
    ("hash2", "p: vec2f", "vec2f"),
    ("noise", "p: vec2f", "f32"),
    ("noise3", "p: vec3f", "f32"),
    ("fbm", "p: vec2f, octaves: i32", "f32"),
    ("fbm3", "p: vec3f, octaves: i32", "f32"),
    ("cells", "p: vec2f", "vec3f"),
    ("turn", "p: vec2f, angle: f32", "vec2f"),
    ("smin", "a: f32, b: f32, k: f32", "f32"),
    ("segment", "p: vec2f, a: vec2f, b: vec2f", "f32"),
    ("box", "p: vec2f, half: vec2f", "f32"),
    ("luma", "c: vec3f", "f32"),
    ("blend", "a: vec3f, b: vec3f, k: f32", "vec3f"),
    ("ramp", "k: f32, a: vec3f, b: vec3f, c: vec3f", "vec3f"),
    ("over", "under: vec4f, top: vec4f", "vec4f"),
    ("on_picture", "uv: vec2f", "vec2f"),
];

/// A shader ready to become a pipeline.
pub struct Compiled {
    pub module: naga::Module,
    /// It reads what is drawn under it (`below`).
    pub below: bool,
    /// `params` as its uniform holds them.
    pub values: [[f32; 4]; 16],
    /// Params the theme sets and the shader can't take.
    pub notes: Vec<String>,
}

/// `code` without its comments (WGSL's block ones nest), to look for names
/// in.
fn uncommented(code: &str) -> String {
    let mut out = String::with_capacity(code.len());
    let (mut rest, mut depth) = (code, 0u32);
    while let Some(c) = rest.chars().next() {
        if depth == 0 && rest.starts_with("//") {
            rest = &rest[rest.find('\n').unwrap_or(rest.len())..];
        } else if rest.starts_with("/*") {
            depth += 1;
            out.push(' ');
            rest = &rest[2..];
        } else if depth > 0 && rest.starts_with("*/") {
            depth -= 1;
            rest = &rest[2..];
        } else {
            if depth == 0 {
                out.push(c);
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// Whether `code` defines a function called `name`.
fn defines(code: &str, name: &str) -> bool {
    code.match_indices("fn").any(|(at, _)| {
        !code[..at].ends_with(is_word)
            && code[at + 2..].starts_with(char::is_whitespace)
            && code[at + 2..]
                .trim_start()
                .strip_prefix(name)
                .is_some_and(|rest| rest.trim_start().starts_with('('))
    })
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `code` calls `name(` anywhere.
fn calls(code: &str, name: &str) -> bool {
    code.match_indices(name).any(|(at, _)| {
        !code[..at].ends_with(is_word) && code[at + name.len()..].trim_start().starts_with('(')
    })
}

/// The params a shader reads: the ones it declares, at the theme's value or
/// their own default, or, for a shader that declares none, the theme's as
/// they are.
fn settle(
    declared: Vec<Declared>,
    set: &[(String, Param)],
    notes: &mut Vec<String>,
) -> Vec<(String, Fallback)> {
    if declared.is_empty() {
        return set
            .iter()
            .map(|(name, value)| (name.clone(), Fallback::Value(*value)))
            .collect();
    }
    let kind = |value: &Fallback| match value {
        Fallback::Value(Param::Number(_)) => "a number".to_string(),
        Fallback::Value(Param::Color(_)) | Fallback::Tone(_) => "a color".to_string(),
        Fallback::Value(Param::Vector { len, .. }) => format!("{len} numbers in a list"),
    };
    for (name, _) in set {
        if !declared.iter().any(|d| d.name == *name) {
            let names: Vec<&str> = declared.iter().map(|d| d.name.as_str()).collect();
            notes.push(format!(
                "params.{name}: the shader has no such param; it takes {}",
                names.join(", ")
            ));
        }
    }
    declared
        .into_iter()
        .map(|d| {
            let set = set
                .iter()
                .find(|(name, _)| *name == d.name)
                .map(|(_, value)| Fallback::Value(*value));
            let value = match set {
                Some(value) if kind(&value) == kind(&d.fallback) => value,
                Some(_) => {
                    notes.push(format!(
                        "params.{}: must be {}; using the shader's own",
                        d.name,
                        kind(&d.fallback)
                    ));
                    d.fallback
                }
                None => d.fallback,
            };
            (d.name, value)
        })
        .collect()
}

/// `0xRRGGBB` as a uniform holds it.
pub fn channels(color: u32) -> [f32; 4] {
    let [_, r, g, b] = color.to_be_bytes();
    [r, g, b, 255].map(|c| f32::from(c) / 255.)
}

/// `code` (called `name` in messages) with the theme's `params`, or why it
/// can't be drawn, with the line it is about.
pub fn compile(name: &str, code: &str, params: &[(String, Param)]) -> Result<Compiled, String> {
    if code.len() as u64 > MAX_CODE {
        return Err(format!("{name} is longer than {} KB", MAX_CODE / 1024));
    }
    let mut notes = Vec::new();
    let declared = declared(code).map_err(|e| format!("{name}, {e}"))?;
    let params = settle(declared, params, &mut notes);
    let bare = uncommented(code);
    if !defines(&bare, "paint") {
        return Err(format!("{name} must define `fn paint(uv: vec2f) -> vec4f`"));
    }
    let below = calls(&bare, "below");

    // The shader goes first: errors then name its own lines.
    let mut source = format!("{code}\n{KIT}\n");
    for (helper, args, result) in HELPERS {
        if !defines(&bare, helper) {
            let names: Vec<&str> = args
                .split(", ")
                .filter_map(|arg| arg.split(':').next())
                .collect();
            let _ = writeln!(
                source,
                "fn {helper}({args}) -> {result} {{ return kit_{helper}({}); }}",
                names.join(", ")
            );
        }
    }
    if below && !defines(&bare, "below") {
        source.push_str(
            "fn below(uv: vec2f) -> vec3f {\n\
             let area = kit_area();\n\
             return textureSampleLevel(kit_under, kit_smooth, area.xy + uv * area.zw, 0.0).rgb;\n}\n",
        );
    }
    let mut values = [[0f32; 4]; 16];
    let mut fields = String::new();
    let mut fill = String::new();
    for (i, (name, value)) in params.iter().enumerate() {
        let (kind, read) = match value {
            Fallback::Value(Param::Number(n)) => {
                values[i][0] = *n;
                ("f32", format!("kit_layer.values[{i}].x"))
            }
            Fallback::Value(Param::Color(color)) => {
                values[i] = channels(*color);
                ("vec3f", format!("kit_layer.values[{i}].xyz"))
            }
            Fallback::Value(Param::Vector { values: v, len }) => {
                values[i] = *v;
                match len {
                    2 => ("vec2f", format!("kit_layer.values[{i}].xy")),
                    3 => ("vec3f", format!("kit_layer.values[{i}].xyz")),
                    _ => ("vec4f", format!("kit_layer.values[{i}]")),
                }
            }
            Fallback::Tone(tone) => ("vec3f", format!("theme.{tone}")),
        };
        let _ = writeln!(fields, "{name}: {kind},");
        let _ = writeln!(fill, "params.{name} = {read};");
    }
    if !params.is_empty() {
        let _ = write!(
            source,
            "struct KitParams {{\n{fields}}}\nvar<private> params: KitParams;\n"
        );
    }
    let _ = write!(
        source,
        "@fragment\nfn shader_fs(in: KitSpot) -> @location(0) vec4f {{\n{fill}\
         return kit_laid(paint(in.uv + scene.pointer * kit_layer.depth * KIT_DRIFT), in.uv);\n}}\n"
    );

    let mut module = naga::front::wgsl::parse_str(&source)
        .map_err(|e| e.emit_to_string_with_path(&source, name))?;
    // The kit's own seven bindings and three entry points, and nothing else.
    let bound = module
        .global_variables
        .iter()
        .filter(|(_, v)| v.binding.is_some())
        .count();
    if bound != 7 || module.entry_points.len() != 3 || !module.overrides.is_empty() {
        return Err(format!(
            "{name} can't declare bindings, overrides or entry points: write only `paint` and the functions it calls"
        ));
    }
    if module
        .global_variables
        .iter()
        .any(|(_, v)| !matches!(v.space, naga::AddressSpace::Private) && v.binding.is_none())
    {
        return Err(format!("{name} can only declare var<private> variables"));
    }
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(&module)
    .map_err(|e| e.emit_to_string_with_path(&source, name))?;
    let work = work(&module);
    if work > WORK {
        return Err(format!(
            "{name} does too much per pixel ({work} steps following every call, {WORK} at most): call fewer functions from functions"
        ));
    }
    bound_loops(&mut module);
    Ok(Compiled {
        module,
        below,
        values,
        notes,
    })
}

/// The most steps one run of an entry point comes to, counting each loop's
/// body once and following calls.
fn work(module: &naga::Module) -> u64 {
    // A function comes after the ones it calls.
    let mut costs: Vec<u64> = Vec::with_capacity(module.functions.len());
    for (_, function) in module.functions.iter() {
        costs.push(cost(function, &costs));
    }
    module
        .entry_points
        .iter()
        .map(|entry| cost(&entry.function, &costs))
        .max()
        .unwrap_or(0)
}

/// It stops at the most a number holds: one that came round to a small
/// number would pass for a light shader.
fn cost(function: &naga::Function, costs: &[u64]) -> u64 {
    (function.expressions.len() as u64).saturating_add(steps(&function.body, costs))
}

fn steps(block: &naga::Block, costs: &[u64]) -> u64 {
    use naga::Statement as S;
    block
        .iter()
        .map(|statement| match statement {
            S::Block(body) => steps(body, costs),
            S::If { accept, reject, .. } => {
                steps(accept, costs).saturating_add(steps(reject, costs))
            }
            S::Switch { cases, .. } => cases.iter().fold(0u64, |sum, case| {
                sum.saturating_add(steps(&case.body, costs))
            }),
            S::Loop {
                body, continuing, ..
            } => steps(body, costs).saturating_add(steps(continuing, costs)),
            S::Call { function, .. } => costs.get(function.index()).copied().unwrap_or(0),
            _ => 1,
        })
        .fold(0, u64::saturating_add)
}

/// Make every loop leave once the pixel has taken [`LOOPS`] turns: at the
/// top of each body, `turns += 1; if turns > LOOPS { break; }`.
fn bound_loops(module: &mut naga::Module) {
    let ty = module.types.insert(
        naga::Type {
            name: None,
            inner: naga::TypeInner::Scalar(naga::Scalar::U32),
        },
        naga::Span::UNDEFINED,
    );
    let turns = module.global_variables.append(
        naga::GlobalVariable {
            name: Some("kit_turns".into()),
            space: naga::AddressSpace::Private,
            binding: None,
            ty,
            init: None,
            memory_decorations: naga::MemoryDecorations::empty(),
        },
        naga::Span::UNDEFINED,
    );
    for (_, function) in module.functions.iter_mut() {
        let naga::Function {
            expressions, body, ..
        } = function;
        bound_block(body, expressions, turns);
    }
    for entry in &mut module.entry_points {
        let naga::Function {
            expressions, body, ..
        } = &mut entry.function;
        bound_block(body, expressions, turns);
    }
}

fn bound_block(
    block: &mut naga::Block,
    expressions: &mut naga::Arena<naga::Expression>,
    turns: naga::Handle<naga::GlobalVariable>,
) {
    use naga::Statement as S;
    for statement in block.iter_mut() {
        match statement {
            S::Block(body) => bound_block(body, expressions, turns),
            S::If { accept, reject, .. } => {
                bound_block(accept, expressions, turns);
                bound_block(reject, expressions, turns);
            }
            S::Switch { cases, .. } => {
                for case in cases {
                    bound_block(&mut case.body, expressions, turns);
                }
            }
            S::Loop {
                body, continuing, ..
            } => {
                bound_block(body, expressions, turns);
                bound_block(continuing, expressions, turns);
                let guard = guard(expressions, turns);
                body.splice(0..0, guard);
            }
            _ => {}
        }
    }
}

fn guard(
    expressions: &mut naga::Arena<naga::Expression>,
    turns: naga::Handle<naga::GlobalVariable>,
) -> naga::Block {
    use naga::{BinaryOperator, Expression as E, Literal, Span, Statement as S};
    let at = Span::UNDEFINED;
    let mut add = |expression| expressions.append(expression, at);
    let pointer = add(E::GlobalVariable(turns));
    let one = add(E::Literal(Literal::U32(1)));
    let most = add(E::Literal(Literal::U32(LOOPS)));
    let before = add(E::Load { pointer });
    let now = add(E::Binary {
        op: BinaryOperator::Add,
        left: before,
        right: one,
    });
    let spent = add(E::Binary {
        op: BinaryOperator::Greater,
        left: now,
        right: most,
    });
    let mut leave = naga::Block::new();
    leave.push(S::Break, at);
    let mut block = naga::Block::new();
    block.push(S::Emit(naga::Range::new_from_bounds(before, spent)), at);
    block.push(
        S::Store {
            pointer,
            value: now,
        },
        at,
    );
    block.push(
        S::If {
            condition: spent,
            accept: leave,
            reject: naga::Block::new(),
        },
        at,
    );
    block
}

#[cfg(test)]
mod tests {
    use super::*;

    fn error(code: &str) -> String {
        match compile("mine.wgsl", code, &[]) {
            Ok(_) => panic!("compiled: {code}"),
            Err(error) => error,
        }
    }

    #[test]
    fn every_built_in_shader_compiles_with_its_own_defaults() {
        for (name, code) in super::super::SHADERS {
            let shader = compile(name, code, &[]).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(shader.notes.is_empty(), "{name}: {:?}", shader.notes);
        }
    }

    #[test]
    fn the_apps_own_modules_are_valid() {
        let layers = format!(
            "{KIT}\n{}\n{}",
            include_str!("layers.wgsl"),
            include_str!("effects.wgsl")
        );
        for (name, source) in [("layers", &*layers), ("post", include_str!("post.wgsl"))] {
            let module = naga::front::wgsl::parse_str(source)
                .unwrap_or_else(|e| panic!("{}", e.emit_to_string_with_path(source, name)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string_with_path(source, name)));
        }
    }

    #[test]
    fn an_error_names_the_shaders_own_line() {
        let error =
            error("fn paint(uv: vec2f) -> vec4f {\n  let a = nope(uv);\n  return vec4f(a);\n}");
        assert!(error.contains("mine.wgsl:2:"), "{error}");
        assert!(error.contains("nope"), "{error}");
    }

    #[test]
    fn a_shader_that_brings_its_own_noise_keeps_it() {
        let code = "fn hash(p: vec3f) -> f32 { return fract(p.x); }\n\
                    fn noise (p: vec3f) -> f32 { return hash(p); }\n\
                    fn paint(uv: vec2f) -> vec4f { return vec4f(noise(uv.xyx) + fbm(uv, 3)); }";
        compile("mine.wgsl", code, &[]).unwrap();
    }

    #[test]
    fn a_shader_has_no_way_past_paint() {
        let paint = "fn paint(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }";
        for extra in [
            "@group(1) @binding(2) var<storage, read_write> out: array<u32>;",
            "@fragment fn other() -> @location(0) vec4f { return vec4f(0.0); }",
            "@compute @workgroup_size(1) fn work() {}",
            "@id(0) override size: f32;",
            "var<workgroup> shared_: u32;",
        ] {
            let error = error(&format!("{extra}\n{paint}"));
            assert!(error.contains("mine.wgsl"), "{extra}: {error}");
        }
        assert!(error("fn other() {}").contains("must define `fn paint"));
    }

    #[test]
    fn calls_that_double_at_every_step_are_refused() {
        // The longest come to more steps than a number holds.
        for depth in [30, 62, 64, 70, 90] {
            let mut code = String::from("fn step0(x: f32) -> f32 { return sin(x); }\n");
            for i in 1..depth {
                let _ = writeln!(
                    code,
                    "fn step{i}(x: f32) -> f32 {{ return step{p}(x) + step{p}(x + 1.0); }}",
                    p = i - 1
                );
            }
            let _ = write!(
                code,
                "fn paint(uv: vec2f) -> vec4f {{ return vec4f(step{}(uv.x)); }}",
                depth - 1
            );
            assert!(error(&code).contains("too much per pixel"), "{depth}");
        }
    }

    #[test]
    fn a_comment_defines_and_calls_nothing() {
        let code = "// fn noise(p: vec2f) -> f32 { return 0.0; }\n\
                    /* fn luma(c: vec3f) /* below(uv) */ fn hash(p: vec2f) */\n\
                    fn paint(uv: vec2f) -> vec4f { return vec4f(noise(uv) + luma(vec3f(hash(uv)))); }";
        let shader = compile("mine.wgsl", code, &[]).unwrap_or_else(|e| panic!("{e}"));
        assert!(!shader.below);
        assert!(error("// fn paint(uv: vec2f) -> vec4f").contains("must define `fn paint"));
    }

    #[test]
    fn declared_params_take_the_themes_value_when_it_fits() {
        let code = "// @param speed 0.5 How fast\n// @param tint accent The color\n\
                    fn paint(uv: vec2f) -> vec4f { return vec4f(params.tint * params.speed, 1.0); }";
        let set = [
            ("speed".to_string(), Param::Number(2.)),
            ("tint".to_string(), Param::Number(1.)),
            ("sped".to_string(), Param::Number(1.)),
        ];
        let shader = compile("mine.wgsl", code, &set).unwrap();
        assert_eq!(shader.values[0][0], 2.);
        assert_eq!(shader.notes.len(), 2, "{:?}", shader.notes);
        assert!(shader.notes[0].contains("it takes speed, tint"));
        assert!(shader.notes[1].contains("must be a color"));
    }
}
