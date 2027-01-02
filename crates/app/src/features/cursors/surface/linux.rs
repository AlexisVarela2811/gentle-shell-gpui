use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::shape::{ConnectionExt as _, SK, SO};
use x11rb::protocol::xproto::{
    ClipOrdering, ColormapAlloc, ConfigureWindowAux, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, Gcontext, ImageFormat, ImageOrder, StackMode, VisualClass, Window,
    WindowClass,
};
use x11rb::rust_connection::RustConnection;

// A dedicated connection owns the window, colormap and GC. Dropping it destroys
// all three, with no GTK event pump or interaction with GPUI's event queue.
pub struct Surface {
    conn: RustConnection,
    window: Window,
    gc: Gcontext,
}

impl Surface {
    pub fn new() -> Option<Self> {
        let (conn, index) = x11rb::connect(None).ok()?;
        let screen = conn.setup().roots.get(index)?;
        // Without a compositor the transparent pixels would obscure the target.
        let selection = format!("_NET_WM_CM_S{index}");
        let atom = conn
            .intern_atom(true, selection.as_bytes())
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == x11rb::NONE
            || conn.get_selection_owner(atom).ok()?.reply().ok()?.owner == x11rb::NONE
            || conn.setup().image_byte_order != ImageOrder::LSB_FIRST
        {
            return None;
        }
        let visual = screen
            .allowed_depths
            .iter()
            .find(|d| d.depth == 32)?
            .visuals
            .iter()
            .find(|v| {
                v.class == VisualClass::TRUE_COLOR
                    && (v.red_mask, v.green_mask, v.blue_mask) == (0xff0000, 0xff00, 0xff)
            })?
            .visual_id;
        let map = conn.generate_id().ok()?;
        let window = conn.generate_id().ok()?;
        let gc = conn.generate_id().ok()?;
        conn.create_colormap(ColormapAlloc::NONE, map, screen.root, visual)
            .ok()?;
        let attrs = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .override_redirect(1)
            .colormap(map);
        conn.create_window(
            32,
            window,
            screen.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            visual,
            &attrs,
        )
        .ok()?;
        // Fail closed: never map a window unless its input region is empty.
        conn.shape_rectangles(
            SO::SET,
            SK::INPUT,
            ClipOrdering::UNSORTED,
            window,
            0,
            0,
            &[],
        )
        .ok()?
        .check()
        .ok()?;
        conn.create_gc(gc, window, &CreateGCAux::new()).ok()?;
        Some(Self { conn, window, gc })
    }

    pub fn show(&mut self, x: f64, y: f64, frame: &image::RgbaImage) {
        let (w, h) = frame.dimensions();
        if w == 0 || h == 0 {
            return;
        }
        let bounds = ConfigureWindowAux::new()
            .x((x - f64::from(w) / 2.).round() as i32)
            .y((y - f64::from(h) / 2.).round() as i32)
            .width(w)
            .height(h)
            .stack_mode(StackMode::ABOVE);
        let _ = self.conn.configure_window(self.window, &bounds);
        let _ = self.conn.map_window(self.window);
        // Leave room for the PutImage header, including BIG-REQUESTS' length.
        let stride = w as usize * 4;
        let rows = (self.conn.maximum_request_bytes() - 28) / stride;
        if rows == 0 {
            return;
        }
        for (i, chunk) in super::bgra(frame).chunks(rows * stride).enumerate() {
            let _ = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                w as u16,
                (chunk.len() / stride) as u16,
                0,
                (i * rows) as i16,
                0,
                32,
                chunk,
            );
        }
        let _ = self.conn.flush();
    }
}
