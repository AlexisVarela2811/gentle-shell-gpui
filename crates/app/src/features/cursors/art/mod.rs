//! Local, inert artwork. GPU cursors use the same checked stage as dynamic themes.
use crate::shared::backdrop::{
    gpu,
    model::{Art, LayerSource},
};
use anyhow::{Result, ensure};
use gentle_core::cursor::{Action, Settings};
use image::RgbaImage;
use resvg::{tiny_skia as sk, usvg};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    sync::Mutex,
};

mod frame;
#[cfg(test)]
mod tests;

pub const GUIDE: &str = include_str!("GUIDE.md");
const BUILTINS: [(&str, &str, &str); 2] = [
    ("petal", "Petal", include_str!("petal.svg")),
    ("arrow", "Arrow", include_str!("arrow.svg")),
];

#[derive(Deserialize, Serialize)]
struct Manifest {
    #[serde(default)]
    title: String,
    file: String,
    #[serde(default)]
    hotspot: [f32; 2],
}

pub struct Sprite {
    art: Drawing,
    hotspot: [f32; 2],
}

enum Drawing {
    Still(sk::Pixmap),
    Shader(Box<Mutex<gpu::Stage>>),
}

fn local(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('.')
        && !name.ends_with(['.', ' '])
        && name.len() <= 200
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(char::is_control)
}

fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_file() && meta.len() <= max, "Invalid cursor file");
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= max, "Cursor file too large");
    Ok(bytes)
}

fn manifest(dir: &Path, id: &str) -> Result<Manifest> {
    ensure!(local(id), "Invalid cursor id");
    let mut spec: Manifest =
        serde_json::from_slice(&read(&dir.join(format!("{id}.json")), 16384)?)?;
    ensure!(
        local(&spec.file) && spec.hotspot.iter().all(|v| (0.0..=1.0).contains(v)),
        "Invalid cursor manifest"
    );
    if spec.title.trim().is_empty() {
        spec.title = id.to_owned();
    }
    Ok(spec)
}

pub fn list(dir: &Path) -> Vec<(String, String)> {
    let mut result: Vec<_> = BUILTINS
        .iter()
        .map(|&(id, title, _)| (id.to_owned(), title.to_owned()))
        .collect();
    if let Ok(files) = fs::read_dir(dir) {
        for entry in files.flatten() {
            let name = entry.file_name();
            if let Some(id) = name.to_str().and_then(|s| s.strip_suffix(".json"))
                && !BUILTINS.iter().any(|b| b.0 == id)
                && let Ok(spec) = manifest(dir, id)
            {
                result.push((id.to_owned(), spec.title));
            }
        }
        result[BUILTINS.len()..].sort();
    }
    result
}

fn asset(dir: &Path, file: &str) -> Result<(Drawing, Vec<u8>)> {
    ensure!(local(file), "Invalid cursor file name");
    let path = dir.join(file);
    let ext = path
        .extension()
        .and_then(|v| v.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let bytes = read(
        &path,
        match ext.as_str() {
            "png" => 2 << 20,
            "svg" => 128 << 10,
            "wgsl" => gpu::MAX_SHADER,
            _ => anyhow::bail!("Unsupported cursor asset"),
        },
    )?;
    let art = match ext.as_str() {
        "png" => {
            let mut reader = image::ImageReader::with_format(
                std::io::Cursor::new(&bytes),
                image::ImageFormat::Png,
            );
            let mut limits = image::Limits::default();
            limits.max_image_width = Some(1024);
            limits.max_image_height = Some(1024);
            limits.max_alloc = Some(16 << 20);
            reader.limits(limits);
            Drawing::Still(premultiply(reader.decode()?.into_rgba8()))
        }
        "svg" => Drawing::Still(svg(std::str::from_utf8(&bytes)?)?),
        _ => {
            let code = std::str::from_utf8(&bytes)?;
            let layer =
                serde_json::json!({"layers":[{"type":"shader","shaderCode":code,"detail":1.0}]});
            let (stage, notes) = gentle_core::backdrop_layers::parse(&layer, &|_| None).unwrap();
            let layers = LayerSource {
                stage,
                notes,
                art: vec![Art::Shader {
                    name: file.into(),
                    code: code.into(),
                }],
            };
            let setup = gpu::StageSetup {
                layers: layers.into(),
                covers: false,
                sky: vec![],
                picture: None,
                effects: vec![],
                dim: 0.,
                tones: [0xffffff; 8],
            };
            let (stage, _) = gpu::Stage::new(&setup, None).map_err(anyhow::Error::msg)?;
            ensure!(stage.count() > 0, "Cursor shader rejected");
            Drawing::Shader(Box::new(Mutex::new(stage)))
        }
    };
    Ok((art, bytes))
}

fn svg(code: &str) -> Result<sk::Pixmap> {
    // No compressed input, entities, recursive references or embedded bitmaps.
    let lower = code.to_ascii_lowercase();
    ensure!(
        !["<!doctype", "href", "<image", "<filter", "<pattern"]
            .iter()
            .any(|s| lower.contains(s)),
        "Unsupported SVG reference or effect"
    );
    let tree = usvg::Tree::from_data_nested(code.as_bytes(), &Default::default())?;
    let size = tree.size();
    let scale = 160. / size.width().max(size.height());
    let mut pixmap = sk::Pixmap::new(
        (size.width() * scale).ceil() as u32,
        (size.height() * scale).ceil() as u32,
    )
    .ok_or_else(|| anyhow::anyhow!("Empty cursor"))?;
    resvg::render(
        &tree,
        sk::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

fn premultiply(mut image: RgbaImage) -> sk::Pixmap {
    for p in image.pixels_mut() {
        let a = u16::from(p[3]);
        for c in &mut p.0[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    let size = sk::IntSize::from_wh(image.width(), image.height()).unwrap();
    sk::Pixmap::from_vec(image.into_raw(), size).unwrap()
}

impl Sprite {
    pub fn load(dir: &Path, id: &str) -> Result<Self, String> {
        if let Some((_, _, code)) = BUILTINS.iter().find(|b| b.0 == id) {
            return Ok(Self {
                art: Drawing::Still(svg(code).map_err(|e| e.to_string())?),
                hotspot: [0.; 2],
            });
        }
        let spec = manifest(dir, id).map_err(|e| e.to_string())?;
        let (art, _) = asset(dir, &spec.file).map_err(|e| e.to_string())?;
        Ok(Self {
            art,
            hotspot: spec.hotspot,
        })
    }
}

pub fn import_file(source: &Path, dir: &Path) -> Result<String, String> {
    fn import(source: &Path, dir: &Path) -> Result<String> {
        let parent = source
            .parent()
            .ok_or_else(|| anyhow::anyhow!("Missing cursor folder"))?;
        let id = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        ensure!(
            local(id) && !BUILTINS.iter().any(|b| b.0 == id),
            "Invalid or reserved cursor id"
        );
        let spec = if source.extension().is_some_and(|e| e == "json") {
            manifest(parent, id)?
        } else {
            Manifest {
                title: id.into(),
                file: source
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .into(),
                hotspot: [0.; 2],
            }
        };
        let (_, bytes) = asset(parent, &spec.file)?;
        let json = serde_json::to_vec_pretty(&spec)?;
        let target = dir.join(format!("{id}.json"));
        ensure!(
            json.len() <= 16384 && !target.try_exists()?,
            "Invalid or duplicate cursor"
        );
        fs::create_dir_all(dir)?;
        fn create(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
            let mut file = fs::File::create_new(path)?;
            if let Err(error) = file.write_all(bytes) {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(error);
            }
            Ok(())
        }
        let artwork = dir.join(spec.file);
        create(&artwork, &bytes)?;
        if let Err(error) = create(&target, &json) {
            let _ = fs::remove_file(artwork);
            return Err(error.into());
        }
        Ok(id.into())
    }
    import(source, dir).map_err(|e| e.to_string())
}
