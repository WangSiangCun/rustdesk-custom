use super::*;
use crate::frame_interpolation::Layout;

impl FlutterHandler {
    pub fn frame_interpolation_supported(&self) -> bool {
        self.use_texture_render.load(Ordering::Relaxed)
            && !self.is_multi_ui_session()
            && self
                .session_handlers
                .read()
                .unwrap()
                .values()
                .any(|s| s.displays.len() == 1 && s.renderer.on_rgba_func.is_some())
    }

    pub fn frame_interpolation_enabled(&self) -> bool {
        self.frame_interpolation.enabled()
    }

    pub fn frame_interpolation_flag(&self) -> Arc<AtomicBool> {
        self.frame_interpolation.enabled_flag()
    }

    pub fn set_frame_interpolation(&self, enabled: bool) -> std::io::Result<()> {
        if !enabled || !self.frame_interpolation_supported() {
            self.frame_interpolation.disable();
            return Ok(());
        }
        let sessions = self.session_handlers.clone();
        self.frame_interpolation.enable(move |frame| {
            let mut rgba = scrap::ImageRgb {
                raw: std::mem::take(&mut frame.pixels),
                w: frame.layout.width,
                h: frame.layout.height,
                align: frame.align,
                fmt: if cfg!(target_os = "macos") {
                    scrap::ImageFormat::ARGB
                } else {
                    scrap::ImageFormat::ABGR
                },
            };
            let mut submitted = false;
            for s in sessions.read().unwrap().values() {
                if s.displays.len() != 1 || !s.displays.contains(&frame.display) {
                    continue;
                }
                let ready = s
                    .renderer
                    .map_display_sessions
                    .read()
                    .unwrap()
                    .values()
                    .any(|info| {
                        info.texture_rgba_ptr != 0
                            && (info.size == (0, 0) || info.size == (rgba.w, rgba.h))
                    });
                if !ready {
                    continue;
                }
                if s.renderer.on_rgba(frame.display, &rgba) {
                    if let Some(stream) = &s.event_stream {
                        stream.add(EventToUI::Texture(frame.display, false));
                    }
                }
                submitted = true;
            }
            frame.pixels = std::mem::take(&mut rgba.raw);
            submitted
        })
    }

    pub(super) fn try_frame_interpolation(&self, display: usize, rgba: &scrap::ImageRgb) -> bool {
        if !self.frame_interpolation.enabled() {
            return false;
        }
        if !self.frame_interpolation_supported() || rgba.h == 0 {
            self.frame_interpolation.disable();
            return false;
        }
        let layout = Layout {
            width: rgba.w,
            height: rgba.h,
            stride: rgba.raw.len() / rgba.h,
        };
        self.frame_interpolation
            .submit(&rgba.raw, layout, rgba.align(), display)
    }
}
