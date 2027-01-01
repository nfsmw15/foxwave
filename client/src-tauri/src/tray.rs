//! Tray icon with live state: the fox head of the logo, a blue dot for unread
//! messages, a green dot while transmitting (red while muted), grey while
//! disconnected.
//!
//! On Linux the icon is a StatusNotifierItem (via `ksni`), because the
//! AppIndicator backend can't tell left from right clicks: left click opens
//! the window, right click shows the menu. Elsewhere Tauri's tray is used.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrayState {
    pub connected: bool,
    pub transmitting: bool,
    pub muted: bool,
    pub unread: bool,
}

/// The fox head (`client/logo/foxwave-head.svg`) as plain RGBA.
const HEAD: &[u8; HEAD_SIZE * HEAD_SIZE * 4] = include_bytes!("../icons/tray-head-128.rgba");
const HEAD_SIZE: usize = 128;
const GREEN: [u8; 3] = [60, 207, 122];
const RED: [u8; 3] = [239, 91, 91];
/// Unread marker; blue stands out from the orange fox and isn't mistaken for
/// the red "mic off" dot.
const BLUE: [u8; 3] = [79, 140, 255];
const OUTLINE: [u8; 3] = [22, 24, 29];

/// Colour of the head at one pixel of a `size`×`size` icon: the average of the
/// part of the picture it covers, with straight alpha.
fn head_pixel(x: u32, y: u32, size: u32) -> ([f32; 3], f32) {
    let scale = HEAD_SIZE as f32 / size as f32;
    let range = |v: u32| (v as f32 * scale, (v + 1) as f32 * scale);
    let ((x0, x1), (y0, y1)) = (range(x), range(y));
    let (mut rgb, mut alpha, mut area) = ([0.0f32; 3], 0.0f32, 0.0f32);
    for sy in y0 as usize..(y1.ceil() as usize).min(HEAD_SIZE) {
        for sx in x0 as usize..(x1.ceil() as usize).min(HEAD_SIZE) {
            let w = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)) * (y1.min(sy as f32 + 1.0) - y0.max(sy as f32));
            let p = &HEAD[(sy * HEAD_SIZE + sx) * 4..][..4];
            let a = w * p[3] as f32 / 255.0;
            for c in 0..3 {
                rgb[c] += p[c] as f32 * a;
            }
            alpha += a;
            area += w;
        }
    }
    (rgb.map(|c| c / alpha.max(1e-6)), alpha / area.max(1e-6))
}

/// Draws the icon as RGBA, `size`×`size` pixels.
pub fn draw_rgba(size: u32, state: TrayState) -> Vec<u8> {
    let n = size as f32;
    let mut px = vec![0u8; (size * size * 4) as usize];
    let mut put = |x: u32, y: u32, rgb: [u8; 3], alpha: f32| {
        let i = ((y * size + x) * 4) as usize;
        let a = alpha.clamp(0.0, 1.0);
        let old_a = px[i + 3] as f32 / 255.0;
        let out_a = a + old_a * (1.0 - a);
        for c in 0..3 {
            let old = px[i + c] as f32;
            let blended = (rgb[c] as f32 * a + old * old_a * (1.0 - a)) / out_a.max(1e-6);
            px[i + c] = blended.round() as u8;
        }
        px[i + 3] = (out_a * 255.0).round() as u8;
    };
    for y in 0..size {
        for x in 0..size {
            let (mut rgb, alpha) = head_pixel(x, y, size);
            if !state.connected {
                let grey = (rgb[0] * 0.3 + rgb[1] * 0.59 + rgb[2] * 0.11) * 0.85;
                rgb = [grey; 3];
            }
            if alpha > 0.0 {
                put(x, y, rgb.map(|c| c.round() as u8), alpha);
            }
        }
    }

    // Status dots with a dark ring so they stand out on any panel colour.
    let mut dot = |cx: f32, cy: f32, rgb: [u8; 3]| {
        let r = n * 0.2;
        for y in 0..size {
            for x in 0..size {
                let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
                let ring = (r + 0.5 - d).clamp(0.0, 1.0);
                if ring > 0.0 {
                    put(x, y, OUTLINE, ring);
                }
                let fill = (r - n * 0.06 + 0.5 - d).clamp(0.0, 1.0);
                if fill > 0.0 {
                    put(x, y, rgb, fill);
                }
            }
        }
    };
    if state.connected && (state.transmitting || state.muted) {
        dot(n * 0.24, n * 0.76, if state.muted { RED } else { GREEN });
    }
    if state.unread {
        dot(n * 0.76, n * 0.24, BLUE);
    }
    px
}

pub fn tooltip(state: TrayState) -> String {
    let mut text = String::from("Foxwave");
    if !state.connected {
        text.push_str(" – nicht verbunden");
    } else if state.muted {
        text.push_str(" – Mikrofon aus");
    } else if state.transmitting {
        text.push_str(" – sendet");
    }
    if state.unread {
        text.push_str(" – neue Nachricht");
    }
    text
}

#[cfg(target_os = "linux")]
pub mod sni {
    use std::sync::Arc;

    use tauri::{AppHandle, Manager};

    use super::{draw_rgba, tooltip, TrayState};
    use crate::App;

    pub struct SniTray {
        pub handle: AppHandle,
        pub state: TrayState,
    }

    fn app(tray: &SniTray) -> Arc<App> {
        tray.handle.state::<Arc<App>>().inner().clone()
    }

    impl ksni::Tray for SniTray {
        fn id(&self) -> String {
            "foxwave".into()
        }

        fn title(&self) -> String {
            "Foxwave".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            [22u32, 32, 48, 64]
                .into_iter()
                .map(|size| {
                    // ksni wants ARGB32 in network byte order.
                    let rgba = draw_rgba(size, self.state);
                    let mut argb = Vec::with_capacity(rgba.len());
                    for p in rgba.chunks_exact(4) {
                        argb.extend_from_slice(&[p[3], p[0], p[1], p[2]]);
                    }
                    ksni::Icon {
                        width: size as i32,
                        height: size as i32,
                        data: argb,
                    }
                })
                .collect()
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: tooltip(self.state),
                ..Default::default()
            }
        }

        /// Left click.
        fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
            crate::show_main_window(&self.handle);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            let item = |label: &str, f: fn(&mut SniTray)| -> ksni::MenuItem<Self> {
                StandardItem {
                    label: label.into(),
                    activate: Box::new(move |tray, _xdg_token| f(tray)),
                    ..Default::default()
                }
                .into()
            };
            vec![
                item("Anzeigen", |t| crate::show_main_window(&t.handle)),
                ksni::MenuItem::Separator,
                item("Mikrofon an/aus", |t| app(t).toggle_voice(true)),
                item("Ton an/aus", |t| app(t).toggle_voice(false)),
                item("Trennen", |t| {
                    let app = app(t);
                    app.disconnect(app.focused());
                }),
                ksni::MenuItem::Separator,
                item("Beenden", |t| {
                    app(t).disconnect_all();
                    t.handle.exit(0);
                }),
            ]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_have_the_right_size_and_differ_by_state() {
        let idle = draw_rgba(32, TrayState { connected: true, ..Default::default() });
        assert_eq!(idle.len(), 32 * 32 * 4);
        let sending = draw_rgba(32, TrayState { connected: true, transmitting: true, ..Default::default() });
        let unread = draw_rgba(32, TrayState { connected: true, unread: true, ..Default::default() });
        assert_ne!(idle, sending);
        assert_ne!(idle, unread);
        // Optional visual dump for checking the artwork by eye.
        if let Ok(dir) = std::env::var("TRAY_DUMP") {
            let states = [
                ("offline", TrayState::default()),
                ("idle", TrayState { connected: true, ..Default::default() }),
                ("sending", TrayState { connected: true, transmitting: true, ..Default::default() }),
                ("muted", TrayState { connected: true, muted: true, ..Default::default() }),
                ("unread", TrayState { connected: true, unread: true, ..Default::default() }),
                ("both", TrayState { connected: true, transmitting: true, unread: true, ..Default::default() }),
            ];
            for (name, st) in states {
                std::fs::write(format!("{dir}/{name}.rgba"), draw_rgba(48, st)).unwrap();
            }
        }
    }
}
