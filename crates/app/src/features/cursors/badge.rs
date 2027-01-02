//! A child is identified by its session, not by the tool or its last action.
use image::{Rgba, RgbaImage};

// Preserve the original first sixteen child tints. Pink stays with the parent.
const COLORS: [u32; 16] = [
    0x5bcaff, 0x71e6b5, 0xffbb60, 0xbca3ff, 0xd3ec6c, 0x42e0eb, 0xff8865, 0x749afa, 0xf2da61,
    0xafebda, 0xe29cff, 0x84b9ce, 0xffdaae, 0xa0db72, 0x88aaff, 0xffffef,
];

fn child_color(index: usize) -> u32 {
    if let Some(&color) = COLORS.get(index) {
        return color;
    }
    // An odd stride permutes all 18-bit values before repeating. Even red
    // and blue divisible by four keep these bright tints out of the palette.
    let bits = (index as u32).wrapping_mul(0x278dd);
    let r = 96 + (bits & 63) * 2;
    let g = 128 + ((bits >> 6) & 127);
    let b = 96 + ((bits >> 13) & 31) * 4;
    (r << 16) | (g << 8) | b
}

pub struct Badge {
    label: RgbaImage,
    tint: [u8; 3],
}

impl Badge {
    // Only the app's translated label and a number enter the SVG. Never a session id.
    pub fn new(slot: usize, name: &str) -> Self {
        let color = child_color(slot);
        let svg = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="84" height="22"><rect width="84" height="22" rx="11" fill="#{color:06x}"/><text x="42" y="15" font-size="12" font-weight="bold" text-anchor="middle" fill="#16131d">{name}</text></svg>"##
        );
        let mut label = RgbaImage::new(84, 22);
        if let Ok(pixmap) = crate::shared::backdrop::preview::rasterize_at(&svg, (84, 22), 1.) {
            for (p, s) in label.pixels_mut().zip(pixmap.pixels()) {
                let c = s.demultiply();
                *p = Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
            }
        }
        let [_, r, g, b] = color.to_be_bytes();
        Self {
            label,
            tint: [r, g, b],
        }
    }

    pub fn apply(&self, mut frame: RgbaImage) -> RgbaImage {
        let center = frame.width() / 2;
        let opacity = frame[(center, center)][3];
        // Tint the pink petal and accents without flattening highlights or texture.
        for p in frame
            .pixels_mut()
            .filter(|p| p[3] != 0 && p[0] > p[1] && p[2] > p[1])
        {
            let light = u16::from(p[1]);
            let shade = u16::from(p[0]) - light;
            for (component, tint) in p.0[..3].iter_mut().zip(self.tint) {
                *component = (light + shade * u16::from(tint) / 255) as u8;
            }
        }
        let side = frame.width().max(184);
        let mut result = RgbaImage::new(side, side);
        let offset = i64::from(side / 2 - center);
        image::imageops::replace(&mut result, &frame, offset, offset);
        let mut label = self.label.clone();
        for p in label.pixels_mut() {
            p[3] = (u16::from(p[3]) * u16::from(opacity) / 255) as u8;
        }
        let mid = i64::from(side / 2);
        image::imageops::overlay(&mut result, &label, mid + 4, mid - 42);
        result
    }
}
