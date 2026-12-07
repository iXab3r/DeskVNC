use std::time::{Duration, Instant};

use gpui::{
    Bounds, Context, KeyDownEvent, Pixels, Task, Window, WindowGrabStatus, WindowInputGrab,
};
use remote_input::ImmersiveMode;
use vnc_input_capture::CapturedKey;

use super::{overlays::NoticeKind, tabs::Id, Library};

/// Each acquisition has a fresh native token and event queue. A late release
/// or queued shortcut from a previous pane cannot reach a new owner.
pub(super) struct Capture {
    pub(super) owner: Id,
    acquisition: Id,
    mode: ImmersiveMode,
    bounds: Option<Bounds<Pixels>>,
    grab: Option<WindowInputGrab>,
    #[cfg(any(windows, target_os = "macos"))]
    shortcuts: Option<Box<dyn vnc_input_capture::KeyboardCapture>>,
    started: Instant,
    pending: bool,
    _monitor: Task<()>,
}

#[cfg(any(windows, target_os = "macos"))]
fn native_shortcuts(
    _window: &Window,
    sender: tokio::sync::mpsc::UnboundedSender<CapturedKey>,
) -> anyhow::Result<Box<dyn vnc_input_capture::KeyboardCapture>> {
    #[cfg(target_os = "macos")]
    anyhow::ensure!(vnc_input_capture::permission_granted(),
            "Allow DeskVNC in System Settings → Privacy & Security → Accessibility to capture system shortcuts, then try again");
    let mut backend = vnc_input_capture::create_with_key_handler(move |key| {
        let _ = sender.send(key);
    });
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(_window)
            .map_err(|e| anyhow::anyhow!("Could not identify the session window: {e}"))?
            .as_raw()
        else {
            anyhow::bail!("The session needs a native Windows window");
        };
        backend.set_target_window(Some(handle.hwnd.get()));
    }
    backend.start()?;
    match backend.status() {
        vnc_input_capture::CaptureStatus::Active => Ok(backend),
        vnc_input_capture::CaptureStatus::Unsupported { reason } => anyhow::bail!("{reason}"),
        status => anyhow::bail!("System shortcut capture unavailable ({status:?})"),
    }
}

impl Library {
    pub(super) fn capture_hint(&self, id: Id) -> Option<&'static str> {
        let c = self.immersive.as_ref().filter(|c| c.owner == id)?;
        Some(if c.pending {
            "Waiting for input capture · Ctrl+Shift+I to cancel"
        } else {
            match c.mode {
                ImmersiveMode::Keyboard => "Keyboard captured · Ctrl+Shift+I to release",
                ImmersiveMode::Mouse => "Mouse captured · Ctrl+Shift+I to release",
                ImmersiveMode::Both => "Keyboard and mouse captured · Ctrl+Shift+I to release",
                ImmersiveMode::Off => return None,
            }
        })
    }

    pub(super) fn immersive_keyboard(&self) -> bool {
        self.immersive.as_ref().is_some_and(|c| {
            Some(c.owner) == self.tabs.active_session_id() && c.mode.keyboard() && !c.pending
        })
    }

    pub(super) fn end_immersive(&mut self, cx: &mut Context<Self>) {
        if let Some(capture) = self.immersive.take() {
            let owner = capture.owner;
            drop(capture);
            if let Some(slot) = self.tabs.sessions.get_mut(&owner) {
                if let Err(error) = slot.viewer.input.release() {
                    slot.error = Some(error.to_string());
                }
            }
            cx.notify();
        }
    }

    pub(super) fn immersive_hotkey(
        &mut self,
        event: &KeyDownEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = &event.keystroke;
        let mods = key.modifiers;
        let toggle = mods.control
            && mods.shift
            && !mods.platform
            && !mods.alt
            && key.key.eq_ignore_ascii_case("i");
        let escape = mods.control
            && mods.shift
            && mods.alt
            && key.key == "escape"
            && self.immersive.is_some();
        if !(toggle || escape) || !self.input_is_focused(window) {
            return false;
        }
        let Some(viewer) = self
            .viewer()
            .filter(|v| v.kind() != remote_core::ProtocolKind::Ssh)
        else {
            return false;
        };
        let mode = if self.immersive.is_some() {
            ImmersiveMode::Off
        } else {
            viewer.immersive_preference
        };
        if !event.is_held {
            self.set_immersive(mode, window, cx);
        }
        cx.stop_propagation();
        true
    }

    pub(super) fn set_immersive(
        &mut self,
        mode: ImmersiveMode,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.release_viewer_input(cx);
        if mode == ImmersiveMode::Off || !self.activate_viewer_input(window, cx) {
            cx.notify();
            return;
        }
        let Some(owner) = self.tabs.active_session_id() else {
            return;
        };
        let Some(viewer) = self
            .viewer()
            .filter(|v| v.kind() != remote_core::ProtocolKind::Ssh)
        else {
            return;
        };
        let result = (|| -> anyhow::Result<_> {
            let bounds =
                if mode.mouse() {
                    Some(viewer.capture_bounds.get().ok_or_else(|| {
                        anyhow::anyhow!("The session has no visible capture area")
                    })?)
                } else {
                    None
                };
            let (sender, mut keys) = tokio::sync::mpsc::unbounded_channel();
            let hook_keys = mode.keyboard() && cfg!(any(windows, target_os = "macos"));
            #[cfg(not(any(windows, target_os = "macos")))]
            drop(sender);
            #[cfg(any(windows, target_os = "macos"))]
            let shortcuts = mode
                .keyboard()
                .then(|| native_shortcuts(window, sender))
                .transpose()?;
            let native_keys = mode.keyboard() && !cfg!(any(windows, target_os = "macos"));
            let grab = (native_keys || bounds.is_some())
                .then(|| window.grab_window_input(native_keys, bounds))
                .transpose()?;
            let pending = grab
                .as_ref()
                .is_some_and(|g| g.status() == WindowGrabStatus::Pending);
            let acquisition = super::tabs::next_id();
            let monitor = cx.spawn_in(window, async move |entity, async_cx| loop {
                let timer = async_cx
                    .background_executor()
                    .timer(Duration::from_millis(100));
                let key = tokio::select! {
                    key = keys.recv(), if hook_keys => key,
                    _ = timer => None,
                };
                let keep = async_cx.update(|window, app| {
                    entity.update(app, |view, cx| {
                        view.check_immersive(acquisition, key, window, cx)
                    })
                });
                if !matches!(keep, Ok(Ok(true))) {
                    break;
                }
            });
            Ok(Capture {
                owner,
                acquisition,
                mode,
                bounds,
                grab,
                #[cfg(any(windows, target_os = "macos"))]
                shortcuts,
                started: Instant::now(),
                pending,
                _monitor: monitor,
            })
        })();
        match result {
            Ok(capture) => {
                let pending = capture.pending;
                self.immersive = Some(capture);
                if let Some(viewer) = self.viewer_mut() {
                    viewer.immersive_preference = mode;
                }
                let message = if pending {
                    "Waiting for compositor permission. Ctrl+Shift+I cancels."
                } else {
                    "Immersive input active. Ctrl+Shift+I releases it."
                };
                self.show_notice(NoticeKind::Success, message, false, cx);
            }
            Err(error) => self.show_notice(NoticeKind::Error, error.to_string(), false, cx),
        }
    }

    fn check_immersive(
        &mut self,
        acquisition: Id,
        key: Option<CapturedKey>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(capture) = self
            .immersive
            .as_ref()
            .filter(|c| c.acquisition == acquisition)
        else {
            return false;
        };
        if !self.input_is_focused(window)
            || self.tabs.active_session_id() != Some(capture.owner)
            || !self.viewer().is_some_and(|v| {
                v.input.active()
                    && (!capture.mode.mouse() || capture.bounds == v.capture_bounds.get())
            })
        {
            self.end_immersive(cx);
            return false;
        }
        let status = capture
            .grab
            .as_ref()
            .map_or(WindowGrabStatus::Active, WindowInputGrab::status);
        let expired = capture.pending && capture.started.elapsed() > Duration::from_secs(10);
        if status == WindowGrabStatus::Released || status == WindowGrabStatus::Pending && expired {
            self.end_immersive(cx);
            self.show_notice(
                NoticeKind::Error,
                "The compositor did not retain the input capture",
                false,
                cx,
            );
            return false;
        }
        let granted = capture.pending && status == WindowGrabStatus::Active;
        #[cfg(any(windows, target_os = "macos"))]
        if capture
            .shortcuts
            .as_ref()
            .is_some_and(|backend| !backend.status().is_active())
        {
            self.end_immersive(cx);
            self.show_notice(
                NoticeKind::Error,
                "System shortcut capture was released",
                false,
                cx,
            );
            return false;
        }
        if let Some(key) = key {
            let slot = self
                .tabs
                .sessions
                .get_mut(&capture.owner)
                .expect("focused session");
            if let Err(error) = slot
                .viewer
                .input
                .captured_key(key.keysym, key.scancode, key.down)
            {
                self.end_immersive(cx);
                self.show_notice(NoticeKind::Error, error.to_string(), false, cx);
                return false;
            }
        }
        if granted {
            self.immersive.as_mut().expect("active capture").pending = false;
            self.show_notice(
                NoticeKind::Success,
                "Immersive input active. Ctrl+Shift+I releases it.",
                false,
                cx,
            );
        }
        true
    }
}
