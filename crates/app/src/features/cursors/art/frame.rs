use super::{Action, Drawing, RgbaImage, Settings, Sprite, gpu, premultiply, sk};

impl Sprite {
    /// Straight RGBA; the action point is always in the middle, even as the
    /// silhouette pivots, squashes and recovers around it.
    pub fn frame(&self, prefs: &Settings, action: Action, elapsed_seconds: f32) -> RgbaImage {
        let size = prefs.size.clamp(20, 80);
        let side = size * 3;
        let center = side as f32 * 0.5;
        let unit = size as f32;
        let t = elapsed_seconds.max(0.) * prefs.speed;
        let beat = (t * 8.).sin();
        let mut canvas = sk::Pixmap::new(side, side).unwrap();
        let rendered;
        let sprite = match &self.art {
            Drawing::Still(pixels) => pixels,
            Drawing::Shader(stage) => {
                let moment = gpu::Moment {
                    size: (unit * 2., unit * 2.),
                    time: f64::from(t),
                    picture: None,
                    pointer: (0., 0.),
                    app: Default::default(),
                    look: Default::default(),
                };
                let Ok(mut frame) = stage.lock().unwrap().render(&moment) else {
                    return RgbaImage::new(side, side);
                };
                for p in frame.pixels.pixels_mut() {
                    p.0.swap(0, 2);
                }
                rendered = premultiply(frame.pixels);
                &rendered
            }
        };
        let mut accent = sk::Paint::default();
        accent.set_color_rgba8(255, 91, 137, 240);
        let mut stroke = sk::Stroke {
            width: (unit * 0.06).max(1.5),
            line_cap: sk::LineCap::Round,
            ..Default::default()
        };
        let mut angle = 0.075 * beat;
        let mut scale = 1. + 0.035 * beat;
        match action {
            Action::Click => {
                let wave = (t * 1.65).min(1.);
                scale -= 0.2 * (wave * std::f32::consts::PI).sin();
                stroke.width *= 1. - wave;
                if wave < 1. {
                    let ring =
                        sk::PathBuilder::from_circle(center, center, unit * (0.14 + wave)).unwrap();
                    canvas.stroke_path(&ring, &accent, &stroke, Default::default(), None);
                }
            }
            Action::Typing => {
                let mut caret = sk::PathBuilder::new();
                caret.move_to(center - unit * 0.18, center - unit * 0.23);
                caret.line_to(center - unit * 0.18, center + unit * 0.35);
                stroke.width *= 1. + 0.6 * (t * 16.).cos();
                canvas.stroke_path(
                    &caret.finish().unwrap(),
                    &accent,
                    &stroke,
                    Default::default(),
                    None,
                );
            }
            Action::Scroll => {
                let mut arrows = sk::PathBuilder::new();
                for i in [0., 0.26] {
                    let y = center + unit * (i - 0.55 + 0.22 * beat);
                    arrows.move_to(center - unit * 0.18, y);
                    arrows.line_to(center, y + unit * 0.12);
                    arrows.line_to(center + unit * 0.18, y);
                }
                canvas.stroke_path(
                    &arrows.finish().unwrap(),
                    &accent,
                    &stroke,
                    Default::default(),
                    None,
                );
            }
            Action::Move => angle -= 0.16,
            Action::Idle => {}
        }
        let w = sprite.width() as f32;
        let h = sprite.height() as f32;
        let factor = unit * scale / w.max(h);
        let (sin, cos) = angle.sin_cos();
        let a = factor * cos;
        let b = factor * sin;
        let x = self.hotspot[0] * w;
        let y = self.hotspot[1] * h;
        let transform =
            sk::Transform::from_row(a, b, -b, a, center - a * x + b * y, center - b * x - a * y);
        let mut paint = sk::PixmapPaint {
            quality: sk::FilterQuality::Bilinear,
            ..Default::default()
        };
        if prefs.trail {
            for i in [2., 1.] {
                paint.opacity = 0.22 / i;
                let d = i * unit * 0.14;
                canvas.draw_pixmap(
                    0,
                    0,
                    sprite.as_ref(),
                    &paint,
                    transform.post_translate(-d, d * beat),
                    None,
                );
            }
        }
        paint.opacity = 1.;
        canvas.draw_pixmap(0, 0, sprite.as_ref(), &paint, transform, None);
        let tip = sk::PathBuilder::from_circle(center, center, unit * 0.06).unwrap();
        canvas.fill_path(
            &tip,
            &accent,
            sk::FillRule::Winding,
            Default::default(),
            None,
        );
        let opacity = prefs.opacity * ((1.6 - elapsed_seconds) / 0.4).clamp(0., 1.);
        RgbaImage::from_fn(side, side, |x, y| {
            let p = canvas.pixels()[(y * side + x) as usize].demultiply();
            image::Rgba([
                p.red(),
                p.green(),
                p.blue(),
                (f32::from(p.alpha()) * opacity).round() as u8,
            ])
        })
    }
}
