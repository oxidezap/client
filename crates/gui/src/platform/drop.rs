//! File drops from the window or browser document.

use std::path::PathBuf;

use crate::platform::picker::Chosen;
use gpui::WeakEntity;

/// Decoupled target for drag-and-drop and clipboard file arrivals.
#[allow(dead_code)]
pub trait DropTarget: 'static {
    fn incoming_files_busy(&self) -> bool;
    fn warn_preview_busy(&mut self, cx: &mut gpui::App);
    fn prepare_incoming_files(&mut self, cx: &mut gpui::App) -> Option<(String, u64)>;
    fn finish_incoming_file_read(&mut self, epoch: u64) -> bool;
    fn offer_dropped_files(&mut self, jid: String, chosen: Chosen, cx: &mut gpui::App);
}

#[allow(dead_code)]
pub struct Listener(#[allow(dead_code)] imp::Listener);

#[allow(dead_code)]
pub fn install<T: DropTarget>(
    entity: WeakEntity<T>,
    cx: gpui::AsyncApp,
) -> Result<Listener, String> {
    imp::install(entity, cx).map(Listener)
}

pub fn read_paths(paths: Vec<PathBuf>) -> Result<Chosen, String> {
    imp::read_paths(paths)
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    use super::*;

    pub struct Listener;

    pub fn install<T: DropTarget>(
        _entity: WeakEntity<T>,
        _cx: gpui::AsyncApp,
    ) -> Result<Listener, String> {
        Ok(Listener)
    }

    pub fn read_paths(paths: Vec<PathBuf>) -> Result<Chosen, String> {
        Ok(crate::platform::picker::read_paths(&paths))
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    use super::*;
    use js_sys::Uint8Array;
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen::prelude::Closure;
    use wasm_bindgen_futures::JsFuture;

    pub struct Listener {
        document: web_sys::Document,
        dragover: Closure<dyn FnMut(web_sys::DragEvent)>,
        drop: Closure<dyn FnMut(web_sys::DragEvent)>,
        paste: Closure<dyn FnMut(web_sys::ClipboardEvent)>,
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            let target: &web_sys::EventTarget = self.document.as_ref();
            let _ = target.remove_event_listener_with_callback(
                "dragover",
                self.dragover.as_ref().unchecked_ref(),
            );
            let _ = target
                .remove_event_listener_with_callback("drop", self.drop.as_ref().unchecked_ref());
            let _ = target
                .remove_event_listener_with_callback("paste", self.paste.as_ref().unchecked_ref());
        }
    }

    pub fn install<T: DropTarget>(
        entity: WeakEntity<T>,
        cx: gpui::AsyncApp,
    ) -> Result<Listener, String> {
        let document = web_sys::window()
            .and_then(|window| window.document())
            .ok_or_else(|| "the browser document is unavailable".to_string())?;
        let dragover = Closure::new(|event: web_sys::DragEvent| event.prevent_default());
        let drop_entity = entity.clone();
        let mut drop_app = cx.clone();
        let drop = Closure::new(move |event: web_sys::DragEvent| {
            event.prevent_default();
            // Before the read: while the modal is open the files are still
            // on the disk, so refusing here costs nothing and reading first
            // would copy up to a trip's worth into memory merely to discard
            // it. The race stays answered in `offer_dropped_files`.
            if drop_entity
                .update(&mut drop_app, |app, _| app.incoming_files_busy())
                .unwrap_or(true)
            {
                let _ = drop_entity.update(&mut drop_app, |app, cx| app.warn_preview_busy(cx));
                return;
            }
            let Some(files) = event.data_transfer().and_then(|data| data.files()) else {
                return;
            };
            let files = (0..files.length())
                .filter_map(|index| files.get(index))
                .collect::<Vec<_>>();
            let entity = drop_entity.clone();
            let Some((jid, epoch)) = entity
                .update(&mut drop_app, |app, cx| app.prepare_incoming_files(cx))
                .ok()
                .flatten()
            else {
                return;
            };
            let entity = drop_entity.clone();
            let mut task_app = drop_app.clone();
            drop_app
                .foreground_executor()
                .spawn(async move {
                    let chosen = read_files(files).await;
                    let _ = entity.update(&mut task_app, |app, cx| {
                        if app.finish_incoming_file_read(epoch) {
                            app.offer_dropped_files(jid, chosen, cx);
                        }
                    });
                })
                .detach();
        });
        // Pastes arrive through the document's `paste` event rather than the
        // asynchronous clipboard API: the event carries the files directly —
        // every kind, including videos gpui's own paste handler skips — with
        // no permission prompt, for keyboard, menu and context-menu pastes
        // alike. Text-only pastes carry no files and fall through to gpui's
        // handler, which inserts them into the composer. Never
        // `prevent_default` here: the event is also what feeds gpui's own
        // paste handling.
        let paste_entity = entity;
        let mut paste_app = cx;
        let paste = Closure::new(move |event: web_sys::ClipboardEvent| {
            let files = event
                .clipboard_data()
                .and_then(|data| data.files())
                .map(|list| {
                    (0..list.length())
                        .filter_map(|index| list.get(index))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            if files.is_empty() {
                return;
            }
            // Silent while the modal is open, like every other paste: the
            // files are still on the clipboard, and reading them first
            // would hold a trip's worth of memory merely to discard it.
            if paste_entity
                .update(&mut paste_app, |app, _| app.incoming_files_busy())
                .unwrap_or(true)
            {
                return;
            }
            let Some((jid, epoch)) = paste_entity
                .update(&mut paste_app, |app, cx| app.prepare_incoming_files(cx))
                .ok()
                .flatten()
            else {
                return;
            };
            let entity = paste_entity.clone();
            let mut task_app = paste_app.clone();
            paste_app
                .foreground_executor()
                .spawn(async move {
                    let chosen = read_files(files).await;
                    let _ = entity.update(&mut task_app, |app, cx| {
                        if app.finish_incoming_file_read(epoch) {
                            app.offer_dropped_files(jid, chosen, cx);
                        }
                    });
                })
                .detach();
        });
        let target: &web_sys::EventTarget = document.as_ref();
        target
            .add_event_listener_with_callback("dragover", dragover.as_ref().unchecked_ref())
            .map_err(|e| format!("could not listen for file drags: {e:?}"))?;
        target
            .add_event_listener_with_callback("drop", drop.as_ref().unchecked_ref())
            .map_err(|e| format!("could not listen for file drops: {e:?}"))?;
        target
            .add_event_listener_with_callback("paste", paste.as_ref().unchecked_ref())
            .map_err(|e| format!("could not listen for pastes: {e:?}"))?;
        Ok(Listener {
            document,
            dragover,
            drop,
            paste,
        })
    }

    pub fn read_paths(_paths: Vec<PathBuf>) -> Result<Chosen, String> {
        Err("native file paths are unavailable in the browser".to_string())
    }

    pub async fn read_files(files: Vec<web_sys::File>) -> Chosen {
        let mut chosen = Chosen::default();
        let mut budget = crate::platform::picker::new_budget();
        for file in files {
            let file_name = file.name();
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "File.size is a non-negative byte count"
            )]
            let size = file.size() as u64;
            if let Some(refusal) = budget.refuse(&file_name, size) {
                chosen.refused.push(refusal);
                continue;
            }
            match JsFuture::from(file.array_buffer()).await {
                Ok(buffer) => {
                    let bytes = Uint8Array::new(&buffer).to_vec();
                    budget.took(bytes.len() as u64);
                    let mime_type = if file.type_().is_empty() {
                        crate::platform::picker::mime_for_name(&file_name).to_string()
                    } else {
                        file.type_()
                    };
                    chosen
                        .files
                        .push(crate::platform::picker::Picked::automatic(
                            file_name, mime_type, bytes,
                        ));
                }
                Err(error) => chosen
                    .refused
                    .push(format!("{file_name} could not be read ({error:?}).")),
            }
        }
        chosen
    }
}

#[cfg(target_family = "wasm")]
#[allow(unused_imports)]
pub use imp::read_files;

#[cfg(all(test, not(target_family = "wasm")))]
mod tests {
    use std::path::PathBuf;

    #[test]
    fn a_dropped_file_enters_the_shared_picker_result() {
        let path = std::env::temp_dir().join(format!(
            "oxidezap-drop-test-{}-upload.bin",
            std::process::id()
        ));
        let expected_name = path
            .file_name()
            .expect("test path has a file name")
            .to_string_lossy()
            .into_owned();
        std::fs::write(&path, b"test payload").expect("write test file");

        let chosen = super::read_paths(vec![PathBuf::from(&path)]).expect("read dropped file");
        std::fs::remove_file(path).expect("remove test file");

        assert_eq!(chosen.files.len(), 1);
        assert_eq!(chosen.files[0].file_name, expected_name);
        assert_eq!(chosen.files[0].bytes, b"test payload");
        assert_eq!(chosen.files[0].kind, oxidezap_core::OutgoingMedia::Document);
    }

    #[test]
    fn an_unreadable_dropped_path_surfaces_as_an_error() {
        let chosen = super::read_paths(vec![PathBuf::from("/path/that/does/not/exist")])
            .expect("picker returns refusals per file");

        assert!(chosen.files.is_empty());
        assert_eq!(chosen.refused.len(), 1);
    }
}
