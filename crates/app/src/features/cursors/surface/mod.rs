//! One passive overlay per cursor, created, updated and dropped on GPUI's main thread.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod platform;

pub use platform::Surface;

// Both UpdateLayeredWindow and X11's little-endian ARGB visual expect associated alpha.
#[cfg(any(windows, target_os = "linux"))]
fn bgra(frame: &image::RgbaImage) -> Vec<u8> {
    frame
        .pixels()
        .flat_map(|pixel| {
            let [r, g, b, a] = pixel.0;
            let mul = |c: u8| ((u16::from(c) * u16::from(a) + 127) / 255) as u8;
            [mul(b), mul(g), mul(r), a]
        })
        .collect()
}
