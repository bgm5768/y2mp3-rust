//! Keyboard media keys (⏯ ⏭ ⏮ ⏹) that work even when the window is in the
//! background.
//!
//! On Windows the keys are registered as system hot keys on a small thread
//! of their own, which forwards each press to the app. If another program
//! (a browser, another player) already owns a key, that key stays with it.

use std::sync::mpsc::Receiver;
#[cfg(windows)]
use std::sync::mpsc::channel;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKey {
    PlayPause,
    Next,
    Previous,
    Stop,
}

pub struct MediaKeys {
    rx: Receiver<MediaKey>,
    /// How many of the four keys this app got.
    pub registered: usize,
    #[cfg(windows)]
    thread_id: u32,
}

impl MediaKeys {
    /// Presses since the last call.
    pub fn poll(&self) -> Vec<MediaKey> {
        self.rx.try_iter().collect()
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT, VK_MEDIA_NEXT_TRACK,
        VK_MEDIA_PLAY_PAUSE, VK_MEDIA_PREV_TRACK, VK_MEDIA_STOP,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, PostThreadMessageW, MSG, WM_HOTKEY, WM_QUIT,
    };

    const KEYS: [(i32, u16, MediaKey); 4] = [
        (1, VK_MEDIA_PLAY_PAUSE, MediaKey::PlayPause),
        (2, VK_MEDIA_NEXT_TRACK, MediaKey::Next),
        (3, VK_MEDIA_PREV_TRACK, MediaKey::Previous),
        (4, VK_MEDIA_STOP, MediaKey::Stop),
    ];

    pub fn start(ctx: egui::Context) -> Option<MediaKeys> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel::<(u32, usize)>();
        std::thread::Builder::new()
            .name("media-keys".into())
            .spawn(move || unsafe {
                let thread_id = GetCurrentThreadId();
                let mut registered = Vec::new();
                for (id, vk, _) in KEYS {
                    // No window (0): WM_HOTKEY comes to this thread's queue.
                    if RegisterHotKey(0, id, MOD_NOREPEAT, vk as u32) != 0 {
                        registered.push(id);
                    }
                }
                let _ = ready_tx.send((thread_id, registered.len()));
                if registered.is_empty() {
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    if msg.message == WM_HOTKEY {
                        let id = msg.wParam as i32;
                        if let Some((_, _, key)) = KEYS.iter().find(|(k, _, _)| *k == id) {
                            if tx.send(*key).is_err() {
                                break;
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                for id in registered {
                    UnregisterHotKey(0, id);
                }
            })
            .ok()?;
        let (thread_id, registered) = ready_rx.recv().ok()?;
        if registered == 0 {
            return None;
        }
        Some(MediaKeys {
            rx,
            registered,
            thread_id,
        })
    }

    pub fn stop(keys: &MediaKeys) {
        unsafe {
            PostThreadMessageW(keys.thread_id, WM_QUIT, 0, 0);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn start(_ctx: egui::Context) -> Option<MediaKeys> {
        None
    }

    pub fn stop(_keys: &MediaKeys) {}
}

/// Start listening. None when no key could be taken (or not on Windows).
pub fn start(ctx: egui::Context) -> Option<MediaKeys> {
    imp::start(ctx)
}

impl Drop for MediaKeys {
    fn drop(&mut self) {
        imp::stop(self);
    }
}
