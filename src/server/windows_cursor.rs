use super::*;

pub(in crate::server) struct CursorMetadata {
    display_name: String,
}

impl CursorMetadata {
    pub(in crate::server) fn new(display_idx: usize, source: VideoSource) -> Option<Self> {
        if !source.is_monitor() {
            return None;
        }
        let display = get_display_info(display_idx)?;
        if !crate::virtual_display_manager::amyuni_idd::is_my_display(&display.name) {
            return None;
        }
        Some(Self {
            display_name: display.name,
        })
    }

    pub(in crate::server) fn sync(&self, embedded: bool) {
        SYNC_DISPLAYS
            .lock()
            .unwrap()
            .set_cursor_embedded(&self.display_name, embedded);
    }
}

impl SyncDisplaysInfo {
    fn set_cursor_embedded(&mut self, name: &str, embedded: bool) {
        if let Some(display) = self.displays.iter_mut().find(|d| d.name == name) {
            if display.cursor_embedded != embedded {
                display.cursor_embedded = embedded;
                self.is_synced = false;
                hbb_common::throttled_log!(
                    std::time::Duration::from_secs(5),
                    debug,
                    "Capture cursor embedded changed: display={} embedded={}",
                    name,
                    embedded
                );
            }
        }
    }

    fn update_cursor_displays(&mut self, mut displays: Vec<DisplayInfo>) -> Vec<DisplayInfo> {
        for display in &mut displays {
            if let Some(old) = self.displays.iter().find(|d| d.name == display.name) {
                display.cursor_embedded = old.cursor_embedded;
            }
        }
        self.check_changed(&displays);
        displays
    }
}

// Publish through the display service's existing PeerInfo channel. Cursor-only SwitchDisplay
// would reset the decoder even though the encoder still has its reference frames.
pub(super) fn update_displays(displays: Vec<DisplayInfo>) -> Vec<DisplayInfo> {
    SYNC_DISPLAYS
        .lock()
        .unwrap()
        .update_cursor_displays(displays)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(name: &str) -> DisplayInfo {
        DisplayInfo {
            name: name.to_owned(),
            width: 1920,
            height: 1080,
            ..Default::default()
        }
    }

    #[test]
    fn cursor_mode_survives_full_peer_info_and_enumeration() {
        let mut state = SyncDisplaysInfo {
            displays: vec![display("amyuni")],
            is_synced: true,
        };
        state.set_cursor_embedded("amyuni", true);
        let first = displays_to_msg(state.get_update_sync_displays().unwrap());
        assert!(first.peer_info().displays[0].cursor_embedded);
        let mut changed = display("physical");
        changed.x = 1920;
        let returned = state.update_cursor_displays(vec![display("amyuni"), changed]);
        assert!(returned[0].cursor_embedded);
        let later = displays_to_msg(state.get_update_sync_displays().unwrap());
        assert!(later.peer_info().displays[0].cursor_embedded);
        assert!(!later.peer_info().displays[1].cursor_embedded);
        assert!(state.is_synced);
        state.set_cursor_embedded("amyuni", true);
        assert!(state.get_update_sync_displays().is_none());
    }

    #[test]
    fn dxgi_gdi_and_recovery_update_peer_info_without_resetting_decoder() {
        let mut state = SyncDisplaysInfo {
            displays: vec![display("amyuni")],
            is_synced: true,
        };
        for embedded in [true, false, true] {
            state.set_cursor_embedded("amyuni", embedded);
            let msg = displays_to_msg(state.get_update_sync_displays().unwrap());
            assert!(msg.has_peer_info());
            assert!(!msg.has_misc());
            assert_eq!(msg.peer_info().displays[0].cursor_embedded, embedded);
            assert_eq!(
                (
                    msg.peer_info().displays[0].width,
                    msg.peer_info().displays[0].height
                ),
                (1920, 1080)
            );
        }
    }

    #[test]
    fn reordered_or_removed_displays_do_not_receive_another_outputs_cursor_mode() {
        let mut state = SyncDisplaysInfo {
            displays: vec![display("amyuni"), display("physical")],
            is_synced: true,
        };
        state.set_cursor_embedded("amyuni", true);
        let result = state.update_cursor_displays(vec![display("physical"), display("amyuni")]);
        assert!(!result[0].cursor_embedded);
        assert!(result[1].cursor_embedded);
        let result = state.update_cursor_displays(vec![display("replacement")]);
        assert!(!result[0].cursor_embedded);
        state.get_update_sync_displays();
        state.set_cursor_embedded("amyuni", true);
        assert!(state.get_update_sync_displays().is_none());
        assert!(!state.displays[0].cursor_embedded);
    }
}
