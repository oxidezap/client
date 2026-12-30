//! Browser I/O for the bounded catalog. No session data enters an asset URL.

use super::{Asset, CATALOG, Requests, Store, load, should_remove_cached_key, start};
use std::time::Duration;
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;

const CACHE: &str = "oxidezap-script-fonts-v1";
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
const STORAGE_DEADLINE: Duration = Duration::from_secs(2);

pub(super) fn accepts(_: usize) -> bool {
    true
}

pub(super) fn listen(cx: &mut gpui::App) {
    // A bounded recovery path independent of GPUI's deduplicated reports.
    // The listener and subscription live for the one application's page lifetime.
    let app = cx.to_async();
    let online = Closure::<dyn FnMut()>::new(move || {
        app.update(|cx| {
            let ids = cx.global::<Requests>().0.borrow_mut().retry_failed();
            for id in ids {
                start(id, cx);
            }
        });
    });
    if let Some(window) = web_sys::window() {
        match window.add_event_listener_with_callback("online", online.as_ref().unchecked_ref()) {
            Ok(()) => online.forget(),
            Err(_) => {
                log::warn!("script font retries require a reload: online listener unavailable")
            }
        }
    }
}

pub(super) async fn read(asset: &'static Asset) -> Result<Vec<u8>, String> {
    load(&BrowserStore, asset).await
}

struct BrowserStore;

fn window() -> Result<web_sys::Window, String> {
    web_sys::window().ok_or_else(|| "font loading has no window".into())
}

fn application_directory() -> Result<String, String> {
    // Location rather than document.baseURI: an HTML <base> must not retarget
    // font requests. Resolving "." removes the filename, query and fragment.
    let page = window()?.location().href().map_err(js)?;
    Ok(web_sys::Url::new_with_base(".", &page).map_err(js)?.href())
}

fn url(asset: &Asset) -> Result<String, String> {
    Ok(format!("{}{}", application_directory()?, asset.file))
}

async fn cache() -> Result<web_sys::Cache, String> {
    let storage = window()?.caches().map_err(js)?;
    let cache: web_sys::Cache = JsFuture::from(storage.open(CACHE))
        .await
        .map_err(js)?
        .dyn_into()
        .map_err(js)?;
    // The cache is origin-wide. Retire only this directory's obsolete keys;
    // another installation or nested preview must keep its offline font bytes.
    // Retain the cache name/key format so existing valid entries remain usable.
    let directory = application_directory()?;
    let allowed: Vec<_> = CATALOG
        .iter()
        .map(|asset| format!("{directory}{}", asset.file))
        .collect();
    let keys = JsFuture::from(cache.keys()).await.map_err(js)?;
    for key in js_sys::Array::from(&keys).iter() {
        let request: web_sys::Request = key.dyn_into().map_err(js)?;
        if should_remove_cached_key(&request.url(), &directory, &allowed) {
            JsFuture::from(cache.delete_with_request(&request))
                .await
                .map_err(js)?;
        }
    }
    Ok(cache)
}

impl Store for BrowserStore {
    async fn cached(&self, asset: &Asset) -> Result<Option<Vec<u8>>, String> {
        let read = async {
            let cache = cache().await?;
            let response = JsFuture::from(cache.match_with_str(&url(asset)?))
                .await
                .map_err(js)?;
            if response.is_undefined() {
                return Ok(None);
            }
            let response = response.dyn_into::<web_sys::Response>().map_err(js)?;
            read_response(response, asset).await.map(Some)
        };
        oxidezap_platform::with_timeout(read, STORAGE_DEADLINE)
            .await
            .unwrap_or_else(|| Err("font cache read timed out".into()))
    }

    async fn remove(&self, asset: &Asset) {
        let remove = async {
            let cache = cache().await?;
            JsFuture::from(cache.delete_with_str(&url(asset)?))
                .await
                .map_err(js)?;
            Ok::<_, String>(())
        };
        let _ = oxidezap_platform::with_timeout(remove, STORAGE_DEADLINE).await;
    }

    async fn fetch(&self, asset: &Asset) -> Result<Vec<u8>, String> {
        let controller = web_sys::AbortController::new().map_err(js)?;
        let _abort = AbortOnDrop(controller.clone());
        let init = web_sys::RequestInit::new();
        init.set_mode(web_sys::RequestMode::SameOrigin);
        // Persistent caching is verified above; do not replay an HTTP-cached
        // error or corrupt response during an explicit recovery attempt.
        init.set_cache(web_sys::RequestCache::NoStore);
        init.set_redirect(web_sys::RequestRedirect::Error);
        init.set_signal(Some(&controller.signal()));
        let request = web_sys::Request::new_with_str_and_init(&url(asset)?, &init).map_err(js)?;
        let headers = JsFuture::from(window()?.fetch_with_request(&request));
        let response = oxidezap_platform::with_timeout(headers, IDLE_TIMEOUT)
            .await
            .ok_or_else(|| "font response headers timed out".to_string())?
            .map_err(js)?;
        read_response(response.dyn_into().map_err(js)?, asset).await
    }

    async fn persist(&self, asset: &Asset, bytes: &[u8]) -> Result<(), String> {
        let write = async {
            let cache = cache().await?;
            // A JS-owned copy; browser APIs must not receive a view into shared WASM memory.
            let array = js_sys::Uint8Array::new_with_length(bytes.len() as u32);
            array.copy_from(bytes);
            let response = web_sys::Response::new_with_opt_js_u8_array(Some(&array)).map_err(js)?;
            JsFuture::from(cache.put_with_str(&url(asset)?, &response))
                .await
                .map_err(js)?;
            Ok(())
        };
        oxidezap_platform::with_timeout(write, STORAGE_DEADLINE)
            .await
            .unwrap_or_else(|| Err("font cache write timed out".into()))
    }
}

struct AbortOnDrop(web_sys::AbortController);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}
struct CancelOnDrop(web_sys::ReadableStreamDefaultReader);
impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        let cancel = self.0.cancel();
        oxidezap_platform::spawn(async move {
            let _ = JsFuture::from(cancel).await;
        });
    }
}

async fn read_response(response: web_sys::Response, asset: &Asset) -> Result<Vec<u8>, String> {
    let length = response.headers().get("content-length").map_err(js)?;
    asset.check_response(response.status(), length.as_deref())?;
    let body = response
        .body()
        .ok_or_else(|| "font response has no body".to_string())?;
    let reader = body
        .get_reader()
        .dyn_into::<web_sys::ReadableStreamDefaultReader>()
        .map_err(js)?;
    let reader = CancelOnDrop(reader);
    let mut bytes = Vec::with_capacity(asset.size);
    while let Some(chunk) = oxidezap_platform::with_timeout(next_chunk(&reader.0), IDLE_TIMEOUT)
        .await
        .ok_or_else(|| "font response stalled".to_string())??
    {
        let len = chunk.length() as usize;
        if len > asset.size - bytes.len() {
            return Err("font response exceeds catalog size".into());
        }
        let offset = bytes.len();
        bytes.resize(offset + len, 0);
        chunk.copy_to(&mut bytes[offset..]);
    }
    Ok(bytes)
}

async fn next_chunk(
    reader: &web_sys::ReadableStreamDefaultReader,
) -> Result<Option<js_sys::Uint8Array>, String> {
    loop {
        let next = JsFuture::from(reader.read()).await.map_err(js)?;
        if js_sys::Reflect::get(&next, &JsValue::from_str("done"))
            .map_err(js)?
            .as_bool()
            == Some(true)
        {
            return Ok(None);
        }
        let chunk = js_sys::Reflect::get(&next, &JsValue::from_str("value")).map_err(js)?;
        let chunk = chunk.dyn_into::<js_sys::Uint8Array>().map_err(js)?;
        // An empty chunk must not restart the idle timer.
        if chunk.length() != 0 {
            return Ok(Some(chunk));
        }
    }
}

fn js<T>(_error: T) -> String {
    // Avoid browser exception strings that may contain the page URL/token.
    "browser font storage or network operation failed".into()
}
