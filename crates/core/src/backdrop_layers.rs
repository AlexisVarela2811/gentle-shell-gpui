//! A theme's `layers` and `post`: the backdrop described as data, drawn on
//! the GPU (`crates/app/src/shared/backdrop/gpu/`).
//!
//! ```json
//! "background": {
//!   "layers": [
//!     { "type": "gradient", "colors": ["#0b1a2e", "#05060d"], "angle": 180 },
//!     { "type": "shader", "shader": "aurora", "params": { "speed": 0.6 }, "blend": "screen" },
//!     { "type": "particles", "shape": "petal", "count": 90, "colors": ["#ffd9e6"] }
//!   ],
//!   "post": { "bloom": 0.5, "vignette": 0.3, "grain": 0.2 }
//! }
//! ```
//!
//! Reading never fails as a whole: a value that can't be used takes its
//! default, a layer that can't be drawn is left out, and each is said in a
//! note that names where it is (`layers[1].blend`), so the agent that wrote
//! the theme can fix it.

use serde_json::{Map, Value};

use crate::picture_motion::Found;

/// The most layers a backdrop draws.
pub const MAX_LAYERS: usize = 12;
/// The most particles one layer draws.
pub const MAX_PARTICLES: f32 = 4000.;
/// The most params a shader layer takes.
pub const MAX_PARAMS: usize = 16;
/// The most colors a gradient or a particles layer takes.
pub const MAX_COLORS: usize = 6;

/// The layers, bottom to top, and what is done to the finished picture.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Stage {
    /// Layers chosen from what the theme's picture shows go under these
    /// ([`ambience`]): `"layers": "auto"`, or an `"auto"` in the list.
    pub auto: bool,
    pub layers: Vec<Layer>,
    pub post: Post,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Where the theme file has it, for messages: `layers[2]`.
    pub at: String,
    pub kind: Kind,
    pub blend: Blend,
    /// 0 to 1.
    pub opacity: f32,
    /// `[x, y, w, h]` in shares of the window (of the picture when `pinned`).
    pub area: [f32; 4],
    /// How soft the area's edge is, as a share of the window's height.
    pub feather: f32,
    /// How far it moves against the pointer: 0 holds still, 1 is nearest.
    pub depth: f32,
    /// `area` is on the theme's picture and follows its camera.
    pub pinned: bool,
    /// It is what the others lie on: a person's own background takes its
    /// place. Unless said, the first layer when it fills the window.
    pub ground: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Shader {
        source: ShaderSource,
        params: Vec<(String, Param)>,
        /// The share of the window's pixels it is drawn at, on each side;
        /// `None` takes the shader's own ([`detail`]).
        detail: Option<f32>,
    },
    Particles(Particles),
    Image {
        /// A file beside the theme, or a `data:` URI.
        file: String,
        /// The whole picture shows; otherwise it covers the area.
        contain: bool,
        /// How far its top swings, as a share of its width.
        sway: f32,
    },
    Gradient(Gradient),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ShaderSource {
    /// A `.wgsl` file beside the theme, or a built-in shader.
    Named(String),
    Inline(String),
}

/// What a shader reads as `params.<name>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Param {
    Number(f32),
    /// `0xRRGGBB`.
    Color(u32),
    /// Two to four numbers: the first `len` count.
    Vector {
        values: [f32; 4],
        len: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Blend {
    #[default]
    Normal,
    Add,
    Screen,
    Multiply,
}

impl Blend {
    const ALL: [(&str, Blend); 4] = [
        ("normal", Blend::Normal),
        ("add", Blend::Add),
        ("screen", Blend::Screen),
        ("multiply", Blend::Multiply),
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    #[default]
    Dot,
    Glow,
    Streak,
    Petal,
    Leaf,
    Flake,
    Star,
    Ring,
}

impl Shape {
    const ALL: [(&str, Shape); 8] = [
        ("dot", Shape::Dot),
        ("glow", Shape::Glow),
        ("streak", Shape::Streak),
        ("petal", Shape::Petal),
        ("leaf", Shape::Leaf),
        ("flake", Shape::Flake),
        ("star", Shape::Star),
        ("ring", Shape::Ring),
    ];
}

/// Lengths are in thousandths of the window's height, speeds in those per
/// second: `[far, near]`, as each particle has its own distance.
#[derive(Debug, Clone, PartialEq)]
pub struct Particles {
    pub shape: Shape,
    pub count: u32,
    pub size: [f32; 2],
    pub speed: [f32; 2],
    /// Where they go, normalized; y is down.
    pub direction: [f32; 2],
    /// How far each strays from `direction`, in degrees either way.
    pub spread: f32,
    /// How far they swing across their way.
    pub sway: f32,
    /// Turns per second.
    pub spin: f32,
    /// How much they fade in and out, 0 to 1.
    pub twinkle: f32,
    /// How soft their edges are, 0 to 1.
    pub softness: f32,
    pub alpha: [f32; 2],
    /// `None` takes the theme's accent.
    pub colors: Vec<u32>,
    pub seed: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub radial: bool,
    pub colors: Vec<u32>,
    /// One per color, 0 to 1, rising.
    pub stops: Vec<f32>,
    /// Degrees: 180 is top to bottom, 90 left to right.
    pub angle: f32,
    /// A radial gradient's middle, in shares of the area.
    pub center: [f32; 2],
    /// A radial gradient's reach, as a share of the area's height.
    pub radius: f32,
}

/// What is done to the picture once every layer is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Post {
    /// Light spilling from the bright parts, 0 to 2.
    pub bloom: f32,
    /// How bright a part must be to spill, 0 to 1.5.
    pub threshold: f32,
    /// The edges sink toward the theme's background, 0 to 1.
    pub vignette: f32,
    /// Film grain, 0 to 1.
    pub grain: f32,
    /// In stops, -2 to 2.
    pub exposure: f32,
    /// 1 leaves it, 0.5 to 1.5.
    pub contrast: f32,
    /// 1 leaves it, 0 is gray, 2 the most.
    pub saturation: f32,
    /// -1 cold to 1 warm.
    pub temperature: f32,
    /// Colors parting toward the corners, 0 to 1.
    pub aberration: f32,
}

impl Default for Post {
    fn default() -> Self {
        Self {
            bloom: 0.,
            threshold: 0.7,
            vignette: 0.,
            grain: 0.,
            exposure: 0.,
            contrast: 1.,
            saturation: 1.,
            temperature: 0.,
            aberration: 0.,
        }
    }
}

/// The keys every layer takes.
const COMMON: [&str; 8] = [
    "type", "blend", "opacity", "area", "feather", "depth", "pinned", "ground",
];

/// One JSON object being read: what it can't use goes to `notes`.
struct Fields<'a> {
    at: &'a str,
    map: &'a Map<String, Value>,
    notes: &'a mut Vec<String>,
}

impl Fields<'_> {
    fn note(&mut self, key: &str, what: impl std::fmt::Display) {
        self.notes.push(format!("{}.{key}: {what}", self.at));
    }

    fn within(&mut self, key: &str, n: f64, min: f32, max: f32) -> f32 {
        let value = (n as f32).clamp(min, max);
        if f64::from(min) > n || f64::from(max) < n {
            self.note(key, format!("{n} is outside {min} to {max}; using {value}"));
        }
        value
    }

    fn number(&mut self, key: &str, default: f32, min: f32, max: f32) -> f32 {
        match self.map.get(key) {
            None => default,
            Some(value) => match value.as_f64() {
                Some(n) => self.within(key, n, min, max),
                None => {
                    self.note(key, format!("must be a number; using {default}"));
                    default
                }
            },
        }
    }

    /// `N` numbers; a lone number counts for all when `spread`.
    fn numbers<const N: usize>(
        &mut self,
        key: &str,
        default: [f32; N],
        (min, max): (f32, f32),
        spread: bool,
    ) -> [f32; N] {
        let Some(value) = self.map.get(key) else {
            return default;
        };
        if spread && let Some(n) = value.as_f64() {
            return [self.within(key, n, min, max); N];
        }
        let list: Option<Vec<f64>> = value
            .as_array()
            .and_then(|list| list.iter().map(Value::as_f64).collect());
        match list {
            Some(list) if list.len() == N => {
                std::array::from_fn(|i| self.within(key, list[i], min, max))
            }
            _ => {
                self.note(
                    key,
                    format!("must be {N} numbers in a list; using {default:?}"),
                );
                default
            }
        }
    }

    fn flag(&mut self, key: &str, default: bool) -> bool {
        match self.map.get(key) {
            None => default,
            Some(Value::Bool(on)) => *on,
            Some(_) => {
                self.note(key, format!("must be true or false; using {default}"));
                default
            }
        }
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.map.get(key).and_then(Value::as_str)
    }

    fn one_of<T: Copy + Default>(&mut self, key: &str, all: &[(&str, T)]) -> T {
        let Some(value) = self.map.get(key) else {
            return T::default();
        };
        let found = value
            .as_str()
            .and_then(|name| all.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)));
        match found {
            Some((_, choice)) => *choice,
            None => {
                let names: Vec<&str> = all.iter().map(|(n, _)| *n).collect();
                self.note(
                    key,
                    format!(
                        "{value} isn't one of {}; using {}",
                        names.join(", "),
                        names[0]
                    ),
                );
                T::default()
            }
        }
    }

    fn colors(&mut self, key: &str, resolve: &dyn Fn(&Value) -> Option<u32>) -> Vec<u32> {
        let Some(value) = self.map.get(key) else {
            return Vec::new();
        };
        let list = match value {
            Value::Array(list) => list.as_slice(),
            one => std::slice::from_ref(one),
        };
        let mut colors = Vec::new();
        for value in list {
            match resolve(value) {
                Some(color) => colors.push(color),
                None => self.note(key, format!("{value} isn't a color (#rrggbb)")),
            }
        }
        if colors.len() > MAX_COLORS {
            self.note(key, format!("only the first {MAX_COLORS} colors are used"));
            colors.truncate(MAX_COLORS);
        }
        colors
    }

    /// Say which keys nothing reads: a misspelled one looks like it worked.
    fn unknown(&mut self, known: &[&[&str]]) {
        let known: Vec<&str> = known.concat();
        let strays: Vec<&String> = self
            .map
            .keys()
            .filter(|key| !known.contains(&key.as_str()))
            .collect();
        for key in strays {
            self.note(
                key,
                format!("unknown, ignored; it takes {}", known.join(", ")),
            );
        }
    }
}

/// The `layers` and `post` of a theme's `background`, with notes on what
/// couldn't be used, or `None` when it has neither. `resolve` reads a color
/// as the theme does.
pub fn parse(
    background: &Value,
    resolve: &dyn Fn(&Value) -> Option<u32>,
) -> Option<(Stage, Vec<String>)> {
    let layers = background.get("layers");
    let post = background.get("post");
    if layers.is_none() && post.is_none() {
        return None;
    }
    let mut notes = Vec::new();
    let mut stage = Stage::default();
    match layers {
        Some(Value::Array(list)) => {
            if list.len() > MAX_LAYERS {
                notes.push(format!(
                    "layers: {} is too many; only the first {MAX_LAYERS} are drawn",
                    list.len()
                ));
            }
            for (i, value) in list.iter().take(MAX_LAYERS).enumerate() {
                let at = format!("layers[{i}]");
                if value.as_str() == Some("auto") {
                    stage.auto = true;
                    continue;
                }
                match value.as_object() {
                    Some(map) => stage.layers.extend(layer(&at, map, resolve, &mut notes)),
                    None => notes.push(format!("{at}: must be an object; not drawn")),
                }
            }
        }
        Some(Value::String(auto)) if auto == "auto" => stage.auto = true,
        Some(_) => {
            notes.push("layers: must be a list, or \"auto\"; nothing in it is drawn".into());
        }
        None => {}
    }
    match post {
        Some(Value::Object(map)) => stage.post = read_post(map, &mut notes),
        Some(_) => notes.push("post: must be an object; ignored".into()),
        None => {}
    }
    Some((stage, notes))
}

/// The air a picture calls for, from what was found in it: shafts of its own
/// light, mist over its falls, and in the air more of the snow already
/// there, leaves off its trees, or dust in the light. Every picture gets
/// something, so none looks dead for want of water or trees.
pub fn ambience(found: &Found) -> Vec<Layer> {
    let bright = found.usual > 0.55;
    // On a pale picture added light would only burn it out.
    let light = if bright { Blend::Screen } else { Blend::Add };
    let layer = |kind, blend, opacity, area, depth| Layer {
        at: "layers (auto)".into(),
        kind,
        blend,
        opacity,
        area,
        feather: 0.,
        depth,
        // What belongs to a place in the picture stays on it.
        pinned: depth == 0.,
        ground: false,
    };
    const ALL: [f32; 4] = [0., 0., 1., 1.];
    let shader = |name: &str, params: Vec<(&str, Param)>| Kind::Shader {
        source: ShaderSource::Named(name.into()),
        params: params.into_iter().map(|(n, p)| (n.into(), p)).collect(),
        detail: None,
    };
    let pair = |[x, y]: [f32; 2]| Param::Vector {
        values: [x, y, 0., 0.],
        len: 2,
    };
    let mut layers = Vec::new();
    if let Some(source) = found.source {
        let rays = shader(
            "rays",
            vec![
                ("color", Param::Color(source.color)),
                ("source", pair(source.at)),
                // A pale picture is all light already.
                ("strength", Param::Number(0.24 * (1. - found.usual))),
                ("reach", Param::Number(1.15)),
                ("speed", Param::Number(0.22)),
            ],
        );
        layers.push(layer(rays, Blend::Screen, 1., ALL, 0.));
    }
    if Found::share(&found.falls) > 0.012 {
        let mist = shader(
            "fog",
            vec![
                ("color", Param::Color(found.water)),
                ("density", Param::Number(0.2)),
                ("speed", Param::Number(0.6)),
                ("top", Param::Number(0.1)),
                ("full", Param::Number(1.)),
            ],
        );
        layers.push(layer(mist, Blend::Normal, 1., [0., 0.6, 1., 0.4], 0.));
    }
    let dust = Particles {
        shape: Shape::Glow,
        count: 46,
        size: [3., 10.],
        speed: [3., 11.],
        direction: [0.29, -0.96],
        spread: 70.,
        sway: 24.,
        spin: 0.,
        twinkle: 0.8,
        softness: 0.5,
        alpha: [0.1, 0.5],
        colors: vec![found.source.map_or(0xffe6bc, |s| s.color)],
        seed: 5.,
    };
    let leafy = Found::share(&found.leaves);
    let (kind, blend, depth) = if let Some(specks) = found.specks {
        let size = specks.size * 1000.;
        let snow = Particles {
            shape: Shape::Dot,
            count: 70,
            size: [(size * 0.5).max(1.5), (size * 1.7).clamp(3., 26.)],
            speed: [9., 34.],
            direction: [0.24, 0.97],
            spread: 22.,
            sway: 26.,
            twinkle: 0.15,
            softness: 0.6,
            alpha: [0.2, 0.7],
            colors: vec![specks.color],
            ..dust
        };
        (snow, Blend::Normal, 0.6)
    } else if leafy > 0.015 {
        let leaves = Particles {
            // Blossom has more blue in it than green.
            shape: if found.leaf & 0xff > found.leaf >> 8 & 0xff {
                Shape::Petal
            } else {
                Shape::Leaf
            },
            count: (14. + leafy * 240.).min(48.) as u32,
            size: [4., 16.],
            speed: [12., 38.],
            direction: [0.57, 0.82],
            spread: 26.,
            sway: 42.,
            spin: 0.14,
            twinkle: 0.,
            softness: 0.2,
            alpha: [0.45, 0.9],
            colors: vec![found.leaf],
            ..dust
        };
        (leaves, Blend::Normal, 0.6)
    } else {
        (dust, light, 0.5)
    };
    layers.push(layer(Kind::Particles(kind), blend, 1., ALL, depth));
    layers
}

/// The finish that goes with [`ambience`], where a theme sets none.
pub fn ambient_post(found: &Found) -> Post {
    let bright = found.usual > 0.55;
    Post {
        bloom: 0.2 * (1. - found.usual),
        threshold: 0.9,
        vignette: if bright { 0. } else { 0.2 },
        ..Post::default()
    }
}

fn read_post(map: &Map<String, Value>, notes: &mut Vec<String>) -> Post {
    let mut f = Fields {
        at: "post",
        map,
        notes,
    };
    f.unknown(&[&[
        "bloom",
        "threshold",
        "vignette",
        "grain",
        "exposure",
        "contrast",
        "saturation",
        "temperature",
        "aberration",
    ]]);
    let d = Post::default();
    Post {
        bloom: f.number("bloom", d.bloom, 0., 2.),
        threshold: f.number("threshold", d.threshold, 0., 1.5),
        vignette: f.number("vignette", d.vignette, 0., 1.),
        grain: f.number("grain", d.grain, 0., 1.),
        exposure: f.number("exposure", d.exposure, -2., 2.),
        contrast: f.number("contrast", d.contrast, 0.5, 1.5),
        saturation: f.number("saturation", d.saturation, 0., 2.),
        temperature: f.number("temperature", d.temperature, -1., 1.),
        aberration: f.number("aberration", d.aberration, 0., 1.),
    }
}

fn layer(
    at: &str,
    map: &Map<String, Value>,
    resolve: &dyn Fn(&Value) -> Option<u32>,
    notes: &mut Vec<String>,
) -> Option<Layer> {
    let mut f = Fields { at, map, notes };
    let kind = match f.text("type") {
        Some("shader") => shader(&mut f, resolve)?,
        Some("particles") => Kind::Particles(particles(&mut f, resolve)),
        Some("image") => {
            f.unknown(&[&COMMON, &["image", "fit", "sway"]]);
            let Some(file) = f.text("image").map(str::to_string) else {
                f.note("image", "names the picture's file; not drawn without it");
                return None;
            };
            Kind::Image {
                file,
                contain: f.one_of("fit", &[("cover", false), ("contain", true)]),
                sway: f.number("sway", 0., 0., 0.1),
            }
        }
        Some("gradient") => Kind::Gradient(gradient(&mut f, resolve)?),
        other => {
            let found = other.map_or("missing".to_string(), |name| format!("{name:?} is unknown"));
            f.note(
                "type",
                format!("{found}; one of shader, particles, image, gradient. Not drawn"),
            );
            return None;
        }
    };
    let blend = f.one_of("blend", &Blend::ALL);
    let opacity = f.number("opacity", 1., 0., 1.);
    let area = f.numbers("area", [0., 0., 1., 1.], (-1., 2.), false);
    let fills = at == "layers[0]"
        && !matches!(kind, Kind::Particles(_))
        && (blend, opacity, area) == (Blend::Normal, 1., [0., 0., 1., 1.]);
    Some(Layer {
        at: at.to_string(),
        kind,
        blend,
        opacity,
        area,
        feather: f.number("feather", 0., 0., 0.5),
        depth: f.number("depth", 0., 0., 1.),
        pinned: f.flag("pinned", false),
        ground: f.flag("ground", fills),
    })
}

fn shader(f: &mut Fields, resolve: &dyn Fn(&Value) -> Option<u32>) -> Option<Kind> {
    f.unknown(&[&COMMON, &["shader", "shaderCode", "params", "detail"]]);
    let source = match (f.text("shaderCode"), f.text("shader")) {
        (Some(code), _) => ShaderSource::Inline(code.to_string()),
        (None, Some(name)) => ShaderSource::Named(name.to_string()),
        (None, None) => {
            f.note(
                "shader",
                "names a built-in shader or a .wgsl file beside the theme; not drawn without it",
            );
            return None;
        }
    };
    let mut params = Vec::new();
    match f.map.get("params") {
        None => {}
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let key = format!("params.{name}");
                if !is_name(name) {
                    f.note(&key, "a name is lowercase letters, digits and _; ignored");
                } else if params.len() == MAX_PARAMS {
                    f.note(&key, format!("only {MAX_PARAMS} params are used; ignored"));
                } else if let Some(param) = param(value, resolve) {
                    params.push((name.clone(), param));
                } else {
                    f.note(
                        &key,
                        "must be a number, a color or 2 to 4 numbers in a list; ignored",
                    );
                }
            }
        }
        Some(_) => f.note("params", "must be an object; ignored"),
    }
    let detail = f
        .map
        .contains_key("detail")
        .then(|| f.number("detail", 1., MIN_DETAIL, 1.));
    Some(Kind::Shader {
        source,
        params,
        detail,
    })
}

/// A param a shader file declares, with the value it takes when the theme
/// doesn't set it: `// @param speed 0.6 How fast the curtains sway`.
#[derive(Debug, Clone, PartialEq)]
pub struct Declared {
    pub name: String,
    pub fallback: Fallback,
    pub about: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fallback {
    Value(Param),
    /// One of the theme's own colors ([`TONES`]).
    Tone(&'static str),
}

/// The theme's colors, by the name a shader reads them (`theme.accent`).
pub const TONES: [&str; 8] = [
    "bg", "text", "muted", "accent", "info", "success", "warning", "danger",
];

/// The params a shader's `// @param` lines declare, or what is wrong with one.
pub fn declared(code: &str) -> Result<Vec<Declared>, String> {
    let mut all: Vec<Declared> = Vec::new();
    for (i, line) in code.lines().enumerate() {
        let Some(rest) = line
            .trim()
            .strip_prefix("//")
            .and_then(|rest| rest.trim_start().strip_prefix("@param "))
        else {
            continue;
        };
        let rest = rest.trim();
        let wrong = |what: &str| {
            format!(
                "line {}: {what}; write `// @param speed 0.6 What it does`",
                i + 1
            )
        };
        let (name, rest) = rest
            .split_once(char::is_whitespace)
            .ok_or_else(|| wrong("a param needs a default"))?;
        if !is_name(name) || all.iter().any(|d| d.name == name) {
            return Err(wrong(&format!("{name:?} can't name a param here")));
        }
        let rest = rest.trim_start();
        let end = if rest.starts_with('[') {
            rest.find(']').map(|at| at + 1)
        } else {
            rest.find(char::is_whitespace)
        }
        .unwrap_or(rest.len());
        let (value, about) = rest.split_at(end);
        let fallback = if let Some(tone) = TONES.iter().find(|tone| **tone == value) {
            Fallback::Tone(tone)
        } else {
            let read = match value.strip_prefix('#') {
                Some(hex) if hex.len() == 6 => u32::from_str_radix(hex, 16).ok().map(Param::Color),
                Some(_) => None,
                None => serde_json::from_str::<Value>(value)
                    .ok()
                    .and_then(|value| param(&value, &|_| None)),
            };
            Fallback::Value(read.ok_or_else(|| wrong(&format!("{value:?} isn't a default")))?)
        };
        if all.len() == MAX_PARAMS {
            return Err(wrong(&format!(
                "a shader takes at most {MAX_PARAMS} params"
            )));
        }
        all.push(Declared {
            name: name.to_string(),
            fallback,
            about: about.trim().to_string(),
        });
    }
    Ok(all)
}

/// Whether a shader says, with a `// @still` line, that its picture never
/// changes: it is drawn once, and kept.
pub fn still(code: &str) -> bool {
    code.lines()
        .filter_map(|line| line.trim().strip_prefix("//"))
        .any(|line| line.trim() == "@still")
}

/// The least detail a shader is drawn at.
const MIN_DETAIL: f32 = 0.25;

/// How much detail a shader says it needs, with a `// @detail 0.5` line:
/// one that draws only soft things is drawn smaller and scaled up.
pub fn detail(code: &str) -> f32 {
    code.lines()
        .filter_map(|line| line.trim().strip_prefix("//"))
        .find_map(|line| line.trim().strip_prefix("@detail ")?.trim().parse().ok())
        .map_or(1., |detail: f32| detail.clamp(MIN_DETAIL, 1.))
}

/// A name a shader can read a param by.
fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn param(value: &Value, resolve: &dyn Fn(&Value) -> Option<u32>) -> Option<Param> {
    match value {
        Value::Number(n) => Some(Param::Number(n.as_f64()? as f32)),
        Value::Bool(on) => Some(Param::Number(f32::from(u8::from(*on)))),
        Value::String(_) => resolve(value).map(Param::Color),
        Value::Array(list) if (2..=4).contains(&list.len()) => {
            let mut values = [0.; 4];
            for (slot, value) in values.iter_mut().zip(list) {
                *slot = value.as_f64()? as f32;
            }
            Some(Param::Vector {
                values,
                len: list.len(),
            })
        }
        _ => None,
    }
}

fn particles(f: &mut Fields, resolve: &dyn Fn(&Value) -> Option<u32>) -> Particles {
    f.unknown(&[
        &COMMON,
        &[
            "shape",
            "count",
            "size",
            "speed",
            "direction",
            "spread",
            "sway",
            "spin",
            "twinkle",
            "softness",
            "alpha",
            "colors",
            "seed",
        ],
    ]);
    let [x, y] = f.numbers("direction", [0., 1.], (-1000., 1000.), false);
    let length = x.hypot(y);
    let direction = if length < 1e-3 {
        f.note("direction", "[0, 0] points nowhere; using [0, 1], down");
        [0., 1.]
    } else {
        [x / length, y / length]
    };
    Particles {
        shape: f.one_of("shape", &Shape::ALL),
        count: f.number("count", 120., 1., MAX_PARTICLES) as u32,
        size: f.numbers("size", [3., 9.], (0.2, 1000.), true),
        speed: f.numbers("speed", [10., 40.], (0., 4000.), true),
        direction,
        spread: f.number("spread", 0., 0., 180.),
        sway: f.number("sway", 0., 0., 300.),
        spin: f.number("spin", 0., -4., 4.),
        twinkle: f.number("twinkle", 0., 0., 1.),
        softness: f.number("softness", 0.2, 0., 1.),
        alpha: f.numbers("alpha", [0.35, 0.9], (0., 1.), true),
        colors: f.colors("colors", resolve),
        seed: f.number("seed", 0., 0., 9999.),
    }
}

fn gradient(f: &mut Fields, resolve: &dyn Fn(&Value) -> Option<u32>) -> Option<Gradient> {
    f.unknown(&[
        &COMMON,
        &["kind", "colors", "stops", "angle", "center", "radius"],
    ]);
    let colors = f.colors("colors", resolve);
    if colors.is_empty() {
        f.note("colors", "a gradient needs at least one; not drawn");
        return None;
    }
    let last = (colors.len() - 1).max(1) as f32;
    let even: Vec<f32> = (0..colors.len()).map(|i| i as f32 / last).collect();
    let stops = match f.map.get("stops") {
        None => even,
        Some(value) => {
            let stops: Option<Vec<f32>> = value.as_array().and_then(|list| {
                list.iter()
                    .map(|n| n.as_f64().map(|n| n as f32))
                    .collect::<Option<_>>()
            });
            match stops {
                Some(stops)
                    if stops.len() == colors.len()
                        && stops.iter().all(|s| (0. ..=1.).contains(s))
                        && stops.windows(2).all(|pair| pair[0] <= pair[1]) =>
                {
                    stops
                }
                _ => {
                    f.note(
                        "stops",
                        "must be one rising number from 0 to 1 per color; spacing them evenly",
                    );
                    even
                }
            }
        }
    };
    Some(Gradient {
        radial: f.one_of("kind", &[("linear", false), ("radial", true)]),
        colors,
        stops,
        angle: f.number("angle", 180., -360., 360.),
        center: f.numbers("center", [0.5, 0.5], (-1., 2.), false),
        radius: f.number("radius", 0.7, 0.01, 4.),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hex(value: &Value) -> Option<u32> {
        u32::from_str_radix(value.as_str()?.strip_prefix('#')?, 16).ok()
    }

    fn read(background: Value) -> (Stage, Vec<String>) {
        parse(&background, &hex).expect("a stage")
    }

    #[test]
    fn a_background_without_layers_or_post_has_no_stage() {
        assert_eq!(
            parse(&json!({"scene": "aurora", "sky": ["#000000"]}), &hex),
            None
        );
        assert!(parse(&json!({"post": {"bloom": 1}}), &hex).is_some());
    }

    #[test]
    fn reads_every_kind_of_layer_in_order() {
        let (stage, notes) = read(json!({"layers": [
            {"type": "gradient", "colors": ["#102030", "#405060", "#ffffff"]},
            {"type": "shader", "shader": "aurora", "blend": "screen", "depth": 0.4,
             "params": {"speed": 0.5, "tint": "#ff8800", "wind": [1, -2]}},
            {"type": "image", "image": "hill.png", "fit": "contain", "pinned": true},
            {"type": "particles", "shape": "petal", "count": 40, "size": 12,
             "direction": [3, 4], "colors": "#ffd9e6"}
        ]}));
        assert_eq!(notes, Vec::<String>::new());
        let [sky, shader, image, petals] = stage.layers.as_slice() else {
            panic!("{:?}", stage.layers);
        };
        assert!(matches!(&sky.kind, Kind::Gradient(g) if g.stops == [0., 0.5, 1.]));
        assert!(sky.ground && !shader.ground, "what fills the window first");
        assert_eq!((shader.blend, shader.depth), (Blend::Screen, 0.4));
        let Kind::Shader { source, params, .. } = &shader.kind else {
            panic!()
        };
        assert_eq!(*source, ShaderSource::Named("aurora".into()));
        assert_eq!(params[0], ("speed".into(), Param::Number(0.5)));
        assert_eq!(params[1], ("tint".into(), Param::Color(0xff8800)));
        assert_eq!(
            params[2].1,
            Param::Vector {
                values: [1., -2., 0., 0.],
                len: 2
            }
        );
        assert!(image.pinned && matches!(&image.kind, Kind::Image { contain: true, .. }));
        let Kind::Particles(p) = &petals.kind else {
            panic!()
        };
        assert_eq!((p.shape, p.count, p.size), (Shape::Petal, 40, [12., 12.]));
        assert_eq!(
            (p.direction, p.colors.as_slice()),
            ([0.6, 0.8], &[0xffd9e6][..])
        );
    }

    #[test]
    fn says_where_and_why_a_value_is_not_used() {
        let (stage, notes) = read(json!({
            "layers": [
                {"type": "particles", "count": 90000, "blned": "add", "blend": "addd"},
                {"type": "sparkles"},
                {"type": "shader"},
                {"type": "gradient", "colors": ["#000000", "red"], "stops": [1, 0]},
                7
            ],
            "post": {"bloom": "lots", "blur": 2}
        }));
        // Only what can't be drawn at all is left out.
        assert_eq!(stage.layers.len(), 2);
        assert_eq!(
            stage.layers[1].at, "layers[3]",
            "keeps its place in the file"
        );
        let Kind::Particles(p) = &stage.layers[0].kind else {
            panic!()
        };
        assert_eq!(p.count, 4000);
        assert_eq!(stage.post, Post::default());
        for start in [
            "layers[0].count: 90000 is outside 1 to 4000; using 4000",
            "layers[0].blned: unknown",
            "layers[0].blend: \"addd\" isn't one of normal, add, screen, multiply",
            "layers[1].type: \"sparkles\" is unknown",
            "layers[2].shader:",
            "layers[3].colors: \"red\" isn't a color",
            "layers[3].stops:",
            "layers[4]: must be an object",
            "post.bloom: must be a number",
            "post.blur: unknown",
        ] {
            assert!(
                notes.iter().any(|n| n.starts_with(start)),
                "no {start:?} in {notes:#?}"
            );
        }
    }

    #[test]
    fn a_shader_says_how_it_is_drawn() {
        let code = "// Fog.\n// @detail 0.1\n//  @still\nfn paint() {}";
        assert_eq!((detail(code), still(code)), (0.25, true));
        // Only a line of its own says so.
        let code = "// It is @still here, @detail 0.5\nfn paint() {}";
        assert_eq!((detail(code), still(code)), (1., false));
    }

    #[test]
    fn a_shader_declares_its_params_in_comments() {
        let code = "// Curtains.\n// @param speed 0.6 How fast\n//@param tint accent\n\
                    // @param wind [1, 0.5] Where it blows\n// @param deep #0a1020 The dark\nfn paint() {}";
        let all = declared(code).unwrap();
        let read: Vec<_> = all
            .iter()
            .map(|d| (d.name.as_str(), &d.fallback, d.about.as_str()))
            .collect();
        assert_eq!(
            read,
            [
                ("speed", &Fallback::Value(Param::Number(0.6)), "How fast"),
                ("tint", &Fallback::Tone("accent"), ""),
                (
                    "wind",
                    &Fallback::Value(Param::Vector {
                        values: [1., 0.5, 0., 0.],
                        len: 2
                    }),
                    "Where it blows"
                ),
                ("deep", &Fallback::Value(Param::Color(0x0a1020)), "The dark"),
            ]
        );
        for (bad, line) in [
            ("// @param speed", "line 1"),
            ("\n// @param speed fast", "line 2"),
            ("// @param a 1\n// @param a 2", "line 2"),
        ] {
            let error = declared(bad).unwrap_err();
            assert!(error.starts_with(line), "{error}");
        }
    }

    #[test]
    fn a_param_must_have_a_name_a_shader_can_read() {
        let (stage, notes) = read(json!({"layers": ["auto", {"type": "shader", "shader": "x",
            "params": {"ok_2": 1, "Not Ok": 1, "x); evil(": 1, "list": [1]}}]}));
        let Kind::Shader { params, .. } = &stage.layers[0].kind else {
            panic!()
        };
        assert_eq!(params.len(), 1);
        assert_eq!(notes.len(), 3, "{notes:?}");
    }
}
