//! Tray icon with live state: an orange dot for unread messages, a green dot
//! while transmitting (red while muted), grey while disconnected.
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

const BLUE: [u8; 3] = [79, 140, 255];
const GREY: [u8; 3] = [110, 118, 135];
const GREEN: [u8; 3] = [60, 207, 122];
const RED: [u8; 3] = [239, 91, 91];
/// Unread marker; orange so it isn't mistaken for the red "mic off" dot.
const ORANGE: [u8; 3] = [255, 159, 28];
const OUTLINE: [u8; 3] = [22, 24, 29];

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
    let base = if state.connected { BLUE } else { GREY };

    // Rounded square with anti-aliased corners; bars as in the app icon
    // (designed on a 1024 grid).
    let radius = n * 0.2;
    let bars = [(292.0, 420.0, 604.0), (412.0, 300.0, 724.0), (532.0, 220.0, 804.0), (652.0, 340.0, 684.0)];
    for y in 0..size {
        for x in 0..size {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(radius, n - radius);
            let cy = fy.clamp(radius, n - radius);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let cover = (radius + 0.5 - d).clamp(0.0, 1.0);
            if cover <= 0.0 {
                continue;
            }
            let (gx, gy) = (fx / n * 1024.0, fy / n * 1024.0);
            let on_bar = bars.iter().any(|&(bx, y0, y1)| gx >= bx && gx < bx + 80.0 && gy >= y0 && gy <= y1);
            put(x, y, if on_bar { [255, 255, 255] } else { base }, cover);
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
        dot(n * 0.76, n * 0.24, ORANGE);
    }
    px
}

pub fn tooltip(state: TrayState) -> String {
    let mut text = String::from("VoiceChat");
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
            "voicechat".into()
        }

        fn title(&self) -> String {
            "VoiceChat".into()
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
        fn activate(&mut self, _x: i32, _y: i32) {
            crate::show_main_window(&self.handle);
        }

        fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
            use ksni::menu::StandardItem;
            let item = |label: &str, f: fn(&mut SniTray)| -> ksni::MenuItem<Self> {
                StandardItem {
                    label: label.into(),
                    activate: Box::new(f),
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
