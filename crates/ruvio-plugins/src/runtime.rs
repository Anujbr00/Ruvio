//! JS scraper execution (PluginRuntime.kt port).
//!
//! Kotlin: quickjs-kt `JsRuntime`, polyfill bytecode cached, scraper code
//! wrapped as CommonJS-ish module, then a call trampoline awaits
//! `module.exports.getStreams(tmdbId, mediaType, season, episode)` and
//! captures the JSON result via the `__capture_result` host function.
//! Concurrency: semaphore of 10, 60s timeout per scraper.
//!
//! Rust: **rquickjs** (QuickJS-NG) behind the `js` feature. Bootstrap is the
//! same: polyfill JS (fetch/URL/crypto/timers/promises/TextEncoder/btoa),
//! wrapped module, async call trampoline. `fetch()` in JS bridges back to
//! Rust (reqwest) through an async host function honoring the timeout.

use anyhow::{anyhow, Result};
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::{parse_plugin_results, PluginRuntimeResult};

pub const PLUGIN_TIMEOUT_MS: u64 = 60_000;
pub const MAX_CONCURRENT_PLUGINS: usize = 10;

fn plugin_semaphore() -> &'static tokio::sync::Semaphore {
    static SEMAPHORE: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    SEMAPHORE.get_or_init(|| tokio::sync::Semaphore::new(MAX_CONCURRENT_PLUGINS))
}

#[derive(Debug, Clone)]
pub struct ScraperCall {
    pub code: String,
    pub tmdb_id: String,
    pub media_type: String,
    pub season: Option<i64>,
    pub episode: Option<i64>,
    pub scraper_id: String,
    pub scraper_settings_json: String,
    pub tmdb_api_key: Option<String>,
    /// When false, still runs (Kotlin gates on search pause at a higher layer).
    pub respect_search_pause: bool,
}

static SEARCH_PAUSED: AtomicBool = AtomicBool::new(false);

pub fn set_search_paused(paused: bool) {
    SEARCH_PAUSED.store(paused, Ordering::SeqCst);
}

pub fn search_paused() -> bool {
    SEARCH_PAUSED.load(Ordering::SeqCst)
}

/// Execute one scraper's `getStreams`. Errors yield an empty list (Kotlin
/// logs and returns []), except hard failures (missing engine) which bail.
pub async fn execute_scraper(call: ScraperCall) -> Result<Vec<PluginRuntimeResult>> {
    execute_scraper_timeout(call, PLUGIN_TIMEOUT_MS).await
}

/// `execute_scraper` with an explicit budget. The deadline is enforced
/// inside `run_scraper_raw` (racing the JS promise) rather than by
/// cancelling the outer future, so runtime teardown always runs even on
/// timeout. Errors and timeouts yield an empty list.
async fn execute_scraper_timeout(
    call: ScraperCall,
    timeout_ms: u64,
) -> Result<Vec<PluginRuntimeResult>> {
    if call.respect_search_pause {
        while search_paused() {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        }
    }
    #[cfg(not(feature = "js"))]
    {
        let _ = (call, timeout_ms);
        bail!("Plugin JS runtime requires the `js` Cargo feature (rquickjs). Rebuild with --features js")
    }
    #[cfg(feature = "js")]
    {
        let _permit = plugin_semaphore()
            .acquire()
            .await
            .map_err(|_| anyhow!("plugin semaphore closed"))?;
        match run_scraper_inner(call, timeout_ms).await {
            Ok(results) => Ok(results),
            Err(e) => {
                tracing::warn!("scraper execution failed: {e:#}");
                Ok(Vec::new())
            }
        }
    }
}

/// Settings layout: scraper exports `onSettings()` returning JSON layout.
pub async fn get_settings_layout(code: &str, scraper_id: &str) -> Result<Option<String>> {
    #[cfg(not(feature = "js"))]
    {
        let _ = (code, scraper_id);
        bail!("Plugin JS runtime requires the `js` Cargo feature (rquickjs).")
    }
    #[cfg(feature = "js")]
    {
        let call = ScraperCall {
            code: code.to_string(),
            tmdb_id: String::new(),
            media_type: String::new(),
            season: None,
            episode: None,
            scraper_id: scraper_id.to_string(),
            scraper_settings_json: "{}".to_string(),
            tmdb_api_key: None,
            respect_search_pause: false,
        };
        let raw = run_scraper_raw(call, true, PLUGIN_TIMEOUT_MS).await?;
        Ok(Some(raw))
    }
}

pub fn wrap_plugin_module(code: &str) -> String {
    format!(
        "var module = {{ exports: {{}} }};\nvar exports = module.exports;\n(function() {{\n{code}\n}})();"
    )
}

#[cfg(feature = "js")]
async fn run_scraper_inner(call: ScraperCall, timeout_ms: u64) -> Result<Vec<PluginRuntimeResult>> {
    let raw_result = run_scraper_raw(call, false, timeout_ms).await?;
    Ok(parse_plugin_results(&raw_result))
}

#[cfg(feature = "js")]
async fn run_scraper_raw(call: ScraperCall, settings_mode: bool, timeout_ms: u64) -> Result<String> {
    use rquickjs::function::Async;
    use rquickjs::{async_with, AsyncContext, AsyncRuntime, Function, Promise};
    use std::collections::BTreeMap;
    use std::sync::Mutex as StdMutexSafe;

    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrd};

    #[derive(Default)]
    struct TimerState {
        timeouts: BTreeMap<i64, Arc<AtomicBool>>,
        intervals: BTreeMap<i64, Arc<AtomicBool>>,
        next_id: i64,
    }

    let captured: Arc<StdMutexSafe<Option<String>>> = Arc::new(StdMutexSafe::new(None));
    let timers: Arc<StdMutexSafe<TimerState>> = Arc::new(StdMutexSafe::new(TimerState::default()));
    // Global abort checked by every timer future each slice; covers timers
    // that register after teardown snapshotted the per-id flags.
    let abort_all = Arc::new(AtomicBool::new(false));

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
    let runtime = AsyncRuntime::new().map_err(|e| anyhow!("runtime: {e:?}"))?;
    // Synchronous JS (infinite loops in evals, jobs, timer callbacks)
    // never reaches an await point, so the drive-loop deadline race alone
    // cannot stop it. The interrupt handler is polled by the engine
    // during execution and raises once the deadline passes; the error
    // then propagates through the normal teardown path.
    runtime
        .set_interrupt_handler(Some(Box::new(move || {
            tokio::time::Instant::now() >= deadline
        })))
        .await;
    let context = AsyncContext::full(&runtime).await.map_err(|e| anyhow!("context: {e:?}"))?;

    let call_args = json!({
        "tmdbId": call.tmdb_id,
        "mediaType": call.media_type,
        "season": call.season,
        "episode": call.episode,
    })
    .to_string();
    let scraper_id = call.scraper_id.clone();
    let settings_json = call.scraper_settings_json.clone();
    let tmdb_key = call.tmdb_api_key.clone().unwrap_or_default();

    // --- Fetch host function (reqwest) ---
    struct FetchState {
        client: reqwest::Client,
    }
    let fetch_state = Arc::new(FetchState {
        client: reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_default(),
    });

    // The async_with! macro move-captures the body environment; pass
    // references to the shared Arcs so they stay usable after the block.
    let timers_ref = &timers;
    let captured_ref = &captured;
    let abort_all_ref = &abort_all;
    let deadline_ref = &deadline;

    let js_result = async_with!(context => |ctx| {
        // Due-timer notifications for the drive loop below: timer host
        // futures sleep and send here; the loop fires __fire_timer.
        let (timer_tx, mut timer_rx) = tokio::sync::mpsc::unbounded_channel::<i64>();
        let timer_tx_ref = &timer_tx;
        // __get_scraper_id
        {
            let sid = scraper_id.clone();
            let f = Function::new(ctx.clone(), move || sid.clone())?;
            ctx.globals().set("__get_scraper_id", f)?;
        }
        // __get_scraper_settings
        {
            let sj = settings_json.clone();
            let f = Function::new(ctx.clone(), move || sj.clone())?;
            ctx.globals().set("__get_scraper_settings", f)?;
        }
        // __get_tmdb_api_key
        {
            let tk = tmdb_key.clone();
            let f = Function::new(ctx.clone(), move || tk.clone())?;
            ctx.globals().set("__get_tmdb_api_key", f)?;
        }
        // __get_call_args
        {
            let ca = call_args.clone();
            let f = Function::new(ctx.clone(), move || ca.clone())?;
            ctx.globals().set("__get_call_args", f)?;
        }
        // __capture_result
        {
            let cap = captured_ref.clone();
            let f = Function::new(ctx.clone(), Async(move |text: String| {
                let cap = cap.clone();
                async move {
                    *cap.lock().unwrap() = Some(text);
                }
            }))?;
            ctx.globals().set("__capture_result", f)?;
        }
        // __host_fetch(method, url, headers_json, body) -> JSON string
        {
            let state = fetch_state.clone();
            let f = Function::new(ctx.clone(), Async(move |method: String, url: String, headers_json: String, body: Option<String>| {
                let state = state.clone();
                async move {
                    let client = state.client.clone();
                    let mut req = client.request(
                        reqwest::Method::from_bytes(method.to_ascii_uppercase().as_bytes()).unwrap_or(reqwest::Method::GET),
                        &url,
                    );
                    if let Ok(map) = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&headers_json) {
                        for (k, v) in map {
                            if let Some(s) = v.as_str() {
                                req = req.header(k, s);
                            }
                        }
                    }
                    if let Some(b) = body {
                        req = req.body(b);
                    }
                    match req.send().await {
                        Ok(resp) => {
                            let status = resp.status().as_u16();
                            let status_text = resp.status().canonical_reason().unwrap_or("").to_string();
                            let headers: std::collections::BTreeMap<String, String> = resp
                                .headers()
                                .iter()
                                .filter_map(|(k, v)| v.to_str().ok().map(|s| (k.as_str().to_ascii_lowercase(), s.to_string())))
                                .collect();
                            let bytes = resp.bytes().await.unwrap_or_default();
                            use base64::{Engine as _, engine::general_purpose::STANDARD};
                            let body_text = String::from_utf8_lossy(&bytes).to_string();
                            json!({
                                "status": status,
                                "statusText": status_text,
                                "headers": headers,
                                "body": body_text,
                                "bodyBase64": STANDARD.encode(&bytes),
                            }).to_string()
                        }
                        Err(e) => {
                            json!({"status": 0, "statusText": e.to_string(), "headers": {}, "body": "", "bodyBase64": ""}).to_string()
                        }
                    }
                }
            }))?;
            ctx.globals().set("__host_fetch", f)?;
        }
        // __host_crypto_digest(algo, bytes[]) -> hex. The JS polyfill normalizes
        // strings/ArrayBuffers/TypedArrays to a plain byte array before calling.
        // All listed algorithms are real implementations; unknown names are
        // rejected with an error.
        {
            let f = Function::new(ctx.clone(), Async(move |algo: String, bytes: Vec<u8>| {
                async move {
                    crypto_digest_hex(&algo, &bytes).map_err(|message| rquickjs::Error::IntoJs {
                        from: "crypto_digest_hex",
                        to: "JS string",
                        message: Some(message),
                    })
                }
            }))?;
            ctx.globals().set("__host_crypto_digest", f)?;
        }
        // Timers: host futures only sleep (abort-aware slices) and notify
        // the drive loop over timer_tx; the loop fires __fire_timer under
        // the lock it already holds. A schedular task acquiring the
        // runtime lock itself deadlocks -- both async_with! blocks and
        // idle() hold that lock for their whole duration -- and a
        // captured Ctx clone would pin the JSContext refcount from JS
        // userdata. Cancellation is cooperative via AtomicBool flags.
        {
            let timers_set = timers_ref.clone();
            let abort_set = abort_all_ref.clone();
            let tx_set = timer_tx_ref.clone();
            let f = Function::new(ctx.clone(), Async(move |id: i64, delay: i64| {
                let timers = timers_set.clone();
                let abort_all = abort_set.clone();
                let tx = tx_set.clone();
                async move {
                    let delay_u = (delay.max(0) as u64).min(60_000);
                    let cancelled = Arc::new(AtomicBool::new(false));
                    timers.lock().unwrap().timeouts.insert(id, cancelled.clone());
                    // Sleep in slices so abort flags (set at teardown) take
                    // effect promptly instead of after the full delay.
                    let wake_at = tokio::time::Instant::now() + std::time::Duration::from_millis(delay_u);
                    loop {
                        if cancelled.load(AtomicOrd::SeqCst) || abort_all.load(AtomicOrd::SeqCst) {
                            return Ok::<(), rquickjs::Error>(());
                        }
                        let now = tokio::time::Instant::now();
                        if now >= wake_at {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(25).min(wake_at - now)).await;
                    }
                    if !abort_all.load(AtomicOrd::SeqCst) {
                        let _ = tx.send(id);
                    }
                    Ok::<(), rquickjs::Error>(())
                }
            }))?;
            ctx.globals().set("__host_set_timeout", f)?;

            let timers_clear = timers_ref.clone();
            let f = Function::new(ctx.clone(), Async(move |id: i64| {
                let timers = timers_clear.clone();
                async move {
                    if let Some(flag) = timers.lock().unwrap().timeouts.remove(&id) {
                        flag.store(true, AtomicOrd::SeqCst);
                    }
                    Ok::<(), rquickjs::Error>(())
                }
            }))?;
            ctx.globals().set("__host_clear_timeout", f)?;

            let timers_int = timers_ref.clone();
            let abort_int = abort_all_ref.clone();
            let tx_int = timer_tx_ref.clone();
            let f = Function::new(ctx.clone(), Async(move |id: i64, delay: i64| {
                let timers = timers_int.clone();
                let abort_all = abort_int.clone();
                let tx = tx_int.clone();
                async move {
                    let delay_u = (delay.max(1) as u64).min(60_000);
                    let cancelled = Arc::new(AtomicBool::new(false));
                    timers.lock().unwrap().intervals.insert(id, cancelled.clone());
                    loop {
                        let slice_end = tokio::time::Instant::now() + std::time::Duration::from_millis(delay_u);
                        loop {
                            if cancelled.load(AtomicOrd::SeqCst) || abort_all.load(AtomicOrd::SeqCst) {
                                break;
                            }
                            let now = tokio::time::Instant::now();
                            if now >= slice_end {
                                break;
                            }
                            tokio::time::sleep(std::time::Duration::from_millis(25).min(slice_end - now)).await;
                        }
                        if cancelled.load(AtomicOrd::SeqCst) || abort_all.load(AtomicOrd::SeqCst) {
                            break;
                        }
                        // Notify the drive loop; it fires __fire_timer.
                        let _ = tx.send(id);
                    }
                    Ok::<(), rquickjs::Error>(())
                }
            }))?;
            ctx.globals().set("__host_set_interval", f)?;
        }

        // DOM / cheerio bridge (DomBridge.kt) — scraper crate behind __cheerio_*
        {
            use std::sync::Mutex as StdMutexDom;
            let dom: Arc<StdMutexDom<super::dom::DomBridge>> =
                Arc::new(StdMutexDom::new(super::dom::DomBridge::new()));
            let d = dom.clone();
            let f = Function::new(ctx.clone(), move |html: String| d.lock().unwrap().load(&html))?;
            ctx.globals().set("__cheerio_load", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, selector: String| {
                let d = d.clone();
                async move { d.lock().unwrap().select_json(&doc_id, &selector) }
            }))?;
            ctx.globals().set("__cheerio_select", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String, selector: String| {
                let d = d.clone();
                async move { d.lock().unwrap().find_json(&doc_id, &element_id, &selector) }
            }))?;
            ctx.globals().set("__cheerio_find", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, ids: String| {
                let d = d.clone();
                async move { d.lock().unwrap().text_of(&doc_id, &ids) }
            }))?;
            ctx.globals().set("__cheerio_text", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String| {
                let d = d.clone();
                async move { d.lock().unwrap().html_of(&doc_id, &element_id) }
            }))?;
            ctx.globals().set("__cheerio_html", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String| {
                let d = d.clone();
                async move { d.lock().unwrap().inner_html_of(&doc_id, &element_id) }
            }))?;
            ctx.globals().set("__cheerio_inner_html", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String, name: String| {
                let d = d.clone();
                async move { d.lock().unwrap().attr_of(&doc_id, &element_id, &name) }
            }))?;
            ctx.globals().set("__cheerio_attr", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String| {
                let d = d.clone();
                async move { d.lock().unwrap().next_id(&doc_id, &element_id) }
            }))?;
            ctx.globals().set("__cheerio_next", f)?;
            let d = dom.clone();
            let f = Function::new(ctx.clone(), Async(move |doc_id: String, element_id: String| {
                let d = d.clone();
                async move { d.lock().unwrap().prev_id(&doc_id, &element_id) }
            }))?;
            ctx.globals().set("__cheerio_prev", f)?;
        }

        ctx.eval::<(), _>(POLYFILL_JS)?;
        ctx.eval::<(), _>(super::dom::CHEERIO_JS)?;
        let wrapped = wrap_plugin_module(&call.code);
        ctx.eval::<(), _>(wrapped.as_str())?;
        let trampoline = if settings_mode { SETTINGS_CALL_JS } else { CALL_JS };
        let promise: Promise = ctx.eval(trampoline)?;
        // Drive loop: poll the scraper promise, fire due timers (notified
        // over timer_rx by the host futures), and enforce the deadline --
        // all here, under the lock this block already holds, so teardown
        // below always runs (cancelling an outer future would drop the
        // runtime with live JS objects).
        let mut promise_fut = Box::pin(promise.into_future::<()>());
        'drive: loop {
            while let Ok(id) = timer_rx.try_recv() {
                let fire: Function = ctx.globals().get("__fire_timer")?;
                fire.call::<_, ()>((id,))?;
            }
            let remaining = deadline_ref.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return match ctx.eval::<(), _>("throw new Error('scraper timed out')") {
                    Err(e) => Err(e),
                    Ok(()) => Err(rquickjs::Error::IntoJs {
                        from: "run_scraper_raw",
                        to: "JS promise",
                        message: Some("scraper timed out".to_string()),
                    }),
                };
            }
            tokio::select! {
                biased;
                result = &mut promise_fut => {
                    result?;
                    // Hard deadline bound: an interrupted-but-discarded
                    // looping job (e.g. a stray .then) can let the scraper
                    // promise resolve just past the deadline; that still
                    // counts as a timeout.
                    if tokio::time::Instant::now() >= *deadline_ref {
                        return Err(rquickjs::Error::IntoJs {
                            from: "run_scraper_raw",
                            to: "JS promise",
                            message: Some("scraper timed out".to_string()),
                        });
                    }
                    break 'drive;
                }
                msg = timer_rx.recv() => {
                    if let Some(id) = msg {
                        let fire: Function = ctx.globals().get("__fire_timer")?;
                        fire.call::<_, ()>((id,))?;
                    }
                }
                _ = tokio::time::sleep(remaining) => {
                    return match ctx.eval::<(), _>("throw new Error('scraper timed out')") {
                        Err(e) => Err(e),
                        Ok(()) => Err(rquickjs::Error::IntoJs {
                            from: "run_scraper_raw",
                            to: "JS promise",
                            message: Some("scraper timed out".to_string()),
                        }),
                    };
                }
            }
        }
        Ok::<(), rquickjs::Error>(())
    })
    .await
    .map_err(|e| anyhow!("js: {e:?}"));
    // Teardown below must run even when the JS block failed: dropping
    // the runtime with live JS objects aborts the process.

    // Abort pending timers (interrupted context safety).
    abort_all.store(true, AtomicOrd::SeqCst);
    {
        let mut state = timers.lock().unwrap();
        for (_, flag) in std::mem::take(&mut state.timeouts) {
            flag.store(true, AtomicOrd::SeqCst);
        }
        for (_, flag) in std::mem::take(&mut state.intervals) {
            flag.store(true, AtomicOrd::SeqCst);
        }
        let _ = &mut state.next_id;
    }

    // Drain every remaining job/future (stray promise reactions, aborted
    // timers) so no JS objects outlive the runtime, then drop in order:
    // context frees its pending slot, run_gc collects unreachable cycles,
    // and only then is the runtime freed. This runs even when the JS
    // block above failed (js_result is propagated afterwards).
    runtime.idle().await;
    // No global clearing: host closures capture no Ctx/AsyncContext
    // clones (timer futures only send on a channel), so nothing reachable
    // from JS pins the context refcount. Verified by teardown_tests
    // (prototype / non-configurable / const storage) -- clearing was
    // removed once those passed without it.
    drop(context);
    runtime.run_gc().await;
    runtime.run_gc().await;
    drop(runtime);

    let result = captured
        .lock()
        .unwrap()
        .take()
        .unwrap_or_else(|| "[]".to_string());
    js_result?;
    Ok(result)
}

/// Real host digest backing the `crypto.subtle.digest` polyfill below:
/// hex-encoded MD5/SHA-1/SHA-2. Names are normalized like the polyfill
/// passes them ("SHA-1" -> "sha1"); unknown names are an error
/// (WebCrypto-style rejection), never a silent fallback.
fn crypto_digest_hex(algo: &str, bytes: &[u8]) -> Result<String, String> {
    use sha2::Digest as _;
    fn hex(digest: &[u8]) -> String {
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }
    let normalized: String = algo
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    match normalized.as_str() {
        "md5" => Ok(format!("{:x}", md5::compute(bytes))),
        "sha1" => Ok(hex(&sha1::Sha1::digest(bytes).to_vec())),
        "sha224" => Ok(hex(&sha2::Sha224::digest(bytes).to_vec())),
        "sha256" => Ok(hex(&sha2::Sha256::digest(bytes).to_vec())),
        "sha384" => Ok(hex(&sha2::Sha384::digest(bytes).to_vec())),
        "sha512" => Ok(hex(&sha2::Sha512::digest(bytes).to_vec())),
        _ => Err(format!(
            "Unsupported digest algorithm: {algo} (supported: MD5, SHA-1, SHA-224, SHA-256, SHA-384, SHA-512)"
        )),
    }
}

/// Minimal web polyfill for QuickJS (mirrors JsBindings.kt): timers backed
/// by the runtime's promise loop, fetch bridged by the host (see below),
/// URL, crypto.subtle digest, TextEncoder/Decoder, btoa/atob.
pub const POLYFILL_JS: &str = r#"
if (typeof console === 'undefined') { globalThis.console = { log:function(){}, error:function(){}, warn:function(){}, info:function(){}, debug:function(){} }; }
globalThis.SCRAPER_ID = __get_scraper_id();
globalThis.SCRAPER_SETTINGS = JSON.parse(__get_scraper_settings());
if (typeof TMDB_API_KEY === 'undefined') globalThis.TMDB_API_KEY = __get_tmdb_api_key();
if (typeof globalThis.global === 'undefined') globalThis.global = globalThis;
if (typeof globalThis.window === 'undefined') globalThis.window = globalThis;
if (typeof globalThis.self === 'undefined') globalThis.self = globalThis;

if (typeof setTimeout === 'undefined') {
  var __timer_id = 0; var __timers = {};
  globalThis.setTimeout = function(cb, delay) {
    var id = ++__timer_id;
    __timers[id] = cb;
    __host_set_timeout(id, Math.max(0, Math.min(Number(delay) || 0, 60000)));
    return id;
  };
  globalThis.clearTimeout = function(id) { delete __timers[id]; __host_clear_timeout(id); };
  globalThis.__fire_timer = function(id) {
    var cb = __timers[id]; delete __timers[id];
    if (cb) { try { cb(); } catch(e) { console.error(e); } }
  };
  globalThis.setInterval = function(cb, delay) {
    var id = ++__timer_id; __timers[id] = cb;
    __host_set_interval(id, Math.max(1, Math.min(Number(delay) || 1, 60000)));
    return id;
  };
  globalThis.clearInterval = globalThis.clearTimeout;
}

if (typeof fetch === 'undefined') {
  globalThis.fetch = async function(url, opts) {
    opts = opts || {};
    var method = (opts.method || 'GET').toUpperCase();
    var headers = {};
    if (opts.headers) {
      if (typeof opts.headers.forEach === 'function') opts.headers.forEach(function(v,k){ headers[k]=v; });
      else if (Array.isArray(opts.headers)) opts.headers.forEach(function(p){ headers[p[0]]=p[1]; });
      else Object.keys(opts.headers).forEach(function(k){ headers[k]=opts.headers[k]; });
    }
    var body = opts.body == null ? null : (typeof opts.body === 'string' ? opts.body : String(opts.body));
    var res = await __host_fetch(method, String(url), JSON.stringify(headers), body);
    var parsed = JSON.parse(res);
    if (!parsed.status) throw new Error(parsed.statusText || 'fetch failed');
    return {
      ok: parsed.status >= 200 && parsed.status < 300,
      status: parsed.status,
      statusText: parsed.statusText || '',
      headers: { get: function(name) { return parsed.headers[(name||'').toLowerCase()] || null; } },
      text: async function() { return parsed.body; },
      json: async function() { return JSON.parse(parsed.body); },
      arrayBuffer: async function() {
        var bin = atob(parsed.bodyBase64 || '');
        var buf = new ArrayBuffer(bin.length); var view = new Uint8Array(buf);
        for (var i=0;i<bin.length;i++) view[i] = bin.charCodeAt(i);
        return buf;
      }
    };
  };
}

if (typeof TextEncoder === 'undefined') {
  globalThis.TextEncoder = function() {};
  globalThis.TextEncoder.prototype.encode = function(str) {
    var bin = unescape(encodeURIComponent(String(str)));
    var out = new Uint8Array(bin.length);
    for (var i=0;i<bin.length;i++) out[i] = bin.charCodeAt(i);
    return out;
  };
  globalThis.TextDecoder = function() {};
  globalThis.TextDecoder.prototype.decode = function(bytes) {
    var bin = ''; var arr = new Uint8Array(bytes);
    for (var i=0;i<arr.length;i++) bin += String.fromCharCode(arr[i]);
    return decodeURIComponent(escape(bin));
  };
}

if (typeof btoa === 'undefined') {
  var __b64chars = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  globalThis.btoa = function(str) {
    var bin = unescape(encodeURIComponent(String(str)));
    var out = '', i = 0;
    while (i < bin.length) {
      var a = bin.charCodeAt(i++), b = i < bin.length ? bin.charCodeAt(i++) : NaN, c = i < bin.length ? bin.charCodeAt(i++) : NaN;
      out += __b64chars[a >> 2];
      out += __b64chars.charAt(((a & 3) << 4) | (isNaN(b) ? 0 : b >> 4));
      out += isNaN(b) ? '=' : __b64chars.charAt(((b & 15) << 2) | (isNaN(c) ? 0 : c >> 6));
      out += isNaN(c) ? '=' : __b64chars.charAt(c & 63);
    }
    return out;
  };
  globalThis.atob = function(str) {
    var clean = String(str).replace(/\s/g, '');
    clean = clean.replace(/[^A-Za-z0-9+/=]/g, '');
    var out = '', i = 0;
    while (i < clean.length) {
      var a = __b64chars.indexOf(clean[i++]), b = __b64chars.indexOf(clean[i++]);
      var c = clean[i] === '=' ? -1 : __b64chars.indexOf(clean[i++]);
      var d = clean[i] === '=' ? -1 : __b64chars.indexOf(clean[i++]);
      out += String.fromCharCode((a << 2) | (b >> 4));
      if (c >= 0) out += String.fromCharCode(((b & 15) << 4) | (c >> 2));
      if (d >= 0) out += String.fromCharCode(((c & 3) << 6) | d);
    }
    return out;
  };
}

if (typeof URL === 'undefined') {
  globalThis.URL = function(url, base) {
    var raw = String(url);
    if (base && !/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(raw)) {
      var b = String(base);
      if (raw.startsWith('//')) raw = b.split(':')[0] + ':' + raw;
      else if (raw.startsWith('/')) raw = b.replace(/^(https?:\/\/[^\/]+).*/, '$1') + raw;
      else raw = b.substring(0, b.lastIndexOf('/') + 1) + raw;
    }
    this.href = raw;
    var m = raw.match(/^([a-zA-Z][a-zA-Z0-9+.-]*:)?(\/\/([^\/:?#]*))?([^?#]*)(?:\?([^#]*))?(?:#(.*))?$/);
    this.protocol = (m && m[1]) || '';
    this.host = (m && m[3]) || '';
    this.hostname = this.host.split(':')[0] || '';
    this.pathname = (m && m[4]) || '/';
    this.search = (m && m[5]) ? '?' + m[5] : '';
    this.hash = (m && m[6]) ? '#' + m[6] : '';
    var self = this;
    this.searchParams = {
      _params: new Map((m && m[5] ? m[5].split('&') : []).map(function(p){ var kv = p.split('='); return [decodeURIComponent(kv[0]), decodeURIComponent(kv[1] || '')]; })),
      get: function(k) { return this._params.has(k) ? this._params.get(k) : null; },
      set: function(k, v) { this._params.set(k, String(v)); },
      append: function(k, v) { this._params.set(k, String(v)); },
      has: function(k) { return this._params.has(k); },
      delete: function(k) { this._params.delete(k); },
      toString: function() { return Array.from(this._params.entries()).map(function(e){ return encodeURIComponent(e[0]) + '=' + encodeURIComponent(e[1]); }).join('&'); }
    };
    this.toString = function() { return self.protocol + '//' + self.host + self.pathname + self.search + self.hash; };
  };
  URL.createObjectURL = function() { return ''; };
  URL.revokeObjectURL = function() {};
}

if (typeof crypto === 'undefined' || !crypto.subtle) {
  globalThis.crypto = globalThis.crypto || {};
  globalThis.crypto.getRandomValues = function(arr) {
    for (var i=0;i<arr.length;i++) arr[i] = Math.floor(Math.random()*256);
    return arr;
  };
  globalThis.crypto.subtle = globalThis.crypto.subtle || {};
  globalThis.crypto.subtle.digest = async function(algo, data) {
    var normalizedAlgo = String(algo).toLowerCase().replace(/[^a-z0-9]/g, "");
    if (["md5", "sha1", "sha224", "sha256", "sha384", "sha512"].indexOf(normalizedAlgo) === -1) {
      throw new TypeError("Unsupported digest algorithm: " + algo);
    }
    var bytes = [];
    try {
      if (typeof data === 'string') bytes = Array.from(new TextEncoder().encode(data));
      else if (data && typeof data === 'object' && 'buffer' in data) bytes = Array.from(new Uint8Array(data.buffer, data.byteOffset || 0, data.byteLength));
      else if (data instanceof ArrayBuffer) bytes = Array.from(new Uint8Array(data));
      else bytes = Array.from(data || []);
    } catch (e) { bytes = []; }
    var hex = await __host_crypto_digest(String(algo), bytes);
    var bytes = new Uint8Array(hex.length / 2);
    for (var i=0;i<bytes.length;i++) bytes[i] = parseInt(hex.substr(i*2, 2), 16);
    return bytes.buffer;
  };
}
"#;

pub const CALL_JS: &str = r#"
(async function() {
  try {
    var getStreams = module.exports.getStreams || globalThis.getStreams;
    if (!getStreams) { await __capture_result(JSON.stringify([])); return; }
    var args = JSON.parse(__get_call_args());
    var season = args.season == null ? undefined : args.season;
    var episode = args.episode == null ? undefined : args.episode;
    var result = await getStreams(args.tmdbId, args.mediaType, season, episode);
    await __capture_result(JSON.stringify(result || []));
  } catch (e) {
    await __capture_result(JSON.stringify([]));
  }
})();
"#;

pub const SETTINGS_CALL_JS: &str = r#"
(async function() {
  try {
    var onSettings = (typeof module !== 'undefined' && module.exports && module.exports.onSettings) || globalThis.onSettings;
    if (typeof onSettings === 'function') {
      var layout = await onSettings();
      await __capture_result(JSON.stringify(layout || []));
    } else {
      await __capture_result("[]");
    }
  } catch (e) {
    await __capture_result("[]");
  }
})();
"#;
#[cfg(test)]
mod digest_tests {
    use super::{crypto_digest_hex, execute_scraper, ScraperCall};

    fn digest(algo: &str, data: &[u8]) -> String {
        crypto_digest_hex(algo, data).expect("supported algorithm")
    }

    #[test]
    fn md5_known_vectors() {
        assert_eq!(digest("md5", b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(digest("md5", b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(digest("md5", b"The quick brown fox jumps over the lazy dog"), "9e107d9d372bb6826bd81d3542a419d6");
        assert_eq!(digest("md5", b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "8215ef0796a20bcaaae116d3876c664a");
        assert_eq!(digest("md5", b"abcdefghijklmnopqrstuvwxyz"), "c3fcd3d76192e4007dfb496cca67e13b");
    }

    #[test]
    fn sha1_known_vectors() {
        assert_eq!(digest("sha1", b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(digest("sha1", b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(digest("sha1", b"The quick brown fox jumps over the lazy dog"), "2fd4e1c67a2d28fced849ee1bb76e7391b93eb12");
        assert_eq!(digest("sha1", b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(digest("sha1", b"abcdefghijklmnopqrstuvwxyz"), "32d10c7b8cf96570ca04ce37f2a19d84240d3a89");
    }

    #[test]
    fn sha2_known_vectors() {
        assert_eq!(digest("sha224", b"abc"), "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7");
        assert_eq!(digest("sha256", b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(digest("sha384", b"abc"), "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7");
        assert_eq!(digest("sha512", b"abc"), "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f");
    }

    #[test]
    fn algo_name_normalization() {
        assert_eq!(digest("SHA-1", b"abc"), digest("sha1", b"abc"));
        assert_eq!(digest("MD5", b"abc"), digest("md5", b"abc"));
        assert_eq!(digest("SHA-256", b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn unknown_algorithm_is_an_error() {
        let err = crypto_digest_hex("SHA-999", b"abc").unwrap_err();
        assert!(err.contains("SHA-999"), "unexpected error: {err}");
        assert!(crypto_digest_hex("sha3-256", b"abc").is_err());
        assert!(crypto_digest_hex("", b"abc").is_err());
    }

    #[tokio::test]
    async fn crypto_subtle_digest_end_to_end() {
        let call = ScraperCall {
            code: r#"
globalThis.getStreams = async function() {
  function toHex(buf) {
    return Array.from(new Uint8Array(buf)).map(function(b) { return b.toString(16).padStart(2, '0'); }).join('');
  }
  var sha1 = toHex(await crypto.subtle.digest('SHA-1', 'abc'));
  var md5 = toHex(await crypto.subtle.digest('MD5', 'abc'));
  var sha256 = toHex(await crypto.subtle.digest('SHA-256', new TextEncoder().encode('abc')));
  var unknownFailed = false;
  try {
    await crypto.subtle.digest('SHA-999', 'abc');
  } catch (e) {
    unknownFailed = true;
  }
  return [{ title: 'T', url: 'https://x/v.mkv', quality: sha1 + '|' + md5 + '|' + sha256 + '|' + unknownFailed }];
};
"#.to_string(),
            tmdb_id: "1".to_string(),
            media_type: "movie".to_string(),
            season: None,
            episode: None,
            scraper_id: "digest-test".to_string(),
            scraper_settings_json: "{}".to_string(),
            tmdb_api_key: None,
            respect_search_pause: false,
        };
        let results = execute_scraper(call).await.unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].quality.as_deref(), Some("a9993e364706816aba3e25717850c26c9cd0d89d|900150983cd24fb0d6963f7d28e17f72|ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad|true"));
    }
}

/// Teardown robustness: every case must return (never abort the process,
/// never hang) whatever the scraper does with host functions, promises,
/// or timers. Completion of the test binary is itself the assertion for
/// the abort class; elapsed-time asserts cover the hang class.
#[cfg(test)]
mod teardown_tests {
    use super::{execute_scraper_timeout, PluginRuntimeResult, ScraperCall};
    use std::time::{Duration, Instant};

    fn call(code: &str) -> ScraperCall {
        ScraperCall {
            code: code.to_string(),
            tmdb_id: "1".to_string(),
            media_type: "movie".to_string(),
            season: None,
            episode: None,
            scraper_id: "teardown-test".to_string(),
            scraper_settings_json: "{}".to_string(),
            tmdb_api_key: None,
            respect_search_pause: false,
        }
    }

    async fn run(code: &str, timeout_ms: u64) -> Vec<PluginRuntimeResult> {
        execute_scraper_timeout(call(code), timeout_ms).await.unwrap()
    }

    const FAST: u64 = 5_000;

    /// Host fn kept alive by a top-level const (lexical scope), unreachable
    /// from globalThis properties once clearing runs.
    #[tokio::test]
    async fn host_fn_in_top_level_const_tears_down() {
        let code = r#"
const digest = __host_crypto_digest;
globalThis.getStreams = async function() {
  const hex = await digest('sha1', [97, 98, 99]);
  return [{ title: 'T', url: 'https://x/v.mkv', quality: hex }];
};
"#;
        let results = run(code, FAST).await;
        assert_eq!(results.len(), 1);
        assert_eq!(
            results[0].quality.as_deref(),
            Some("a9993e364706816aba3e25717850c26c9cd0d89d")
        );
    }

    /// Host fn stored on Object.prototype: survives clearing of globalThis
    /// properties, so only the no-captured-Ctx design can tear down.
    #[tokio::test]
    async fn host_fn_on_object_prototype_tears_down() {
        let code = r#"
Object.prototype.__st = __host_set_timeout;
globalThis.getStreams = async function() {
  await Object.prototype.__st(7, 1);
  return [{ title: 'T', url: 'https://x/v.mkv', quality: 'ok' }];
};
"#;
        let results = run(code, FAST).await;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].quality.as_deref(), Some("ok"));
    }

    /// Host fn pinned as a non-configurable, non-writable global: global
    /// clearing cannot remove it. The interval it starts must still be
    /// aborted promptly at teardown.
    #[tokio::test]
    async fn host_fn_nonconfigurable_global_tears_down() {
        let code = r#"
Object.defineProperty(globalThis, 'pinnedHost', {
  value: __host_set_interval, writable: false, configurable: false, enumerable: false
});
globalThis.getStreams = async function() {
  pinnedHost(9, 5);
  return [{ title: 'T', url: 'https://x/v.mkv', quality: 'ok' }];
};
"#;
        let started = Instant::now();
        let results = run(code, FAST).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].quality.as_deref(), Some("ok"));
    }

    #[tokio::test]
    async fn throwing_scraper_tears_down() {
        let code = r#"
globalThis.getStreams = async function() { throw new Error('boom'); };
"#;
        let results = run(code, FAST).await;
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn top_level_throw_tears_down() {
        let code = r#"
throw new Error('top-level boom');
"#;
        let results = run(code, FAST).await;
        assert!(results.is_empty());
    }

    #[tokio::test]
    async fn rejecting_scraper_tears_down() {
        let code = r#"
globalThis.getStreams = function() { return Promise.reject(new Error('nope')); };
"#;
        let results = run(code, FAST).await;
        assert!(results.is_empty());
    }

    /// Promise that never settles: the internal deadline must fire and
    /// teardown must still run (outer-future cancellation would abort).
    #[tokio::test]
    async fn pending_promise_tears_down_on_timeout() {
        let code = r#"
globalThis.getStreams = function() { return new Promise(function() {}); };
"#;
        let started = Instant::now();
        let results = run(code, 500).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(results.is_empty());
    }

    /// Timer scheduled but not awaited: teardown must abort it instead of
    /// idle() hanging until it fires.
    #[tokio::test]
    async fn pending_timer_tears_down() {
        let code = r#"
globalThis.getStreams = async function() {
  __host_set_timeout(12, 60000);
  return [{ title: 'T', url: 'https://x/v.mkv', quality: 'ok' }];
};
"#;
        let started = Instant::now();
        let results = run(code, FAST).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].quality.as_deref(), Some("ok"));
    }

    /// Awaited long timer blows the deadline: timeout path with a live
    /// timer task that teardown must drain.
    #[tokio::test]
    async fn timeout_with_awaited_timer_tears_down() {
        let code = r#"
globalThis.getStreams = async function() {
  await __host_set_timeout(11, 30000);
  return [{ title: 'T', url: 'https://x/v.mkv', quality: 'late' }];
};
"#;
        let started = Instant::now();
        let results = run(code, 500).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(results.is_empty());
    }

    /// Synchronous infinite loop in the wrapped module's top level: only
    /// the QuickJS interrupt handler can stop it (no await is reached).
    #[tokio::test]
    async fn top_level_infinite_loop_times_out_and_tears_down() {
        let started = Instant::now();
        let results = run("while (true) {}\n", 500).await;
        assert!(started.elapsed() >= Duration::from_millis(400));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(results.is_empty());
    }

    /// Infinite loop in a promise callback (.then microtask): the job
    /// executes during the drive loop's poll and must be interrupted at
    /// the deadline.
    #[tokio::test]
    async fn promise_callback_infinite_loop_times_out_and_tears_down() {
        let code = r#"
globalThis.getStreams = async function() {
  Promise.resolve().then(function() { while (true) {} });
  await null;
  return [{ title: 'T', url: 'https://x/v.mkv' }];
};
"#;
        let started = Instant::now();
        let results = run(code, 500).await;
        assert!(started.elapsed() >= Duration::from_millis(400));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(results.is_empty());
    }

    /// Infinite loop inside a timer callback: __fire_timer runs under the
    /// drive loop's lock; the interrupt handler must abort it at the
    /// deadline so teardown still runs.
    #[tokio::test]
    async fn timer_callback_infinite_loop_times_out_and_tears_down() {
        let code = r#"
globalThis.getStreams = async function() {
  setTimeout(function() { while (true) {} }, 1);
  await __host_set_timeout(99, 50);
  return [{ title: 'T', url: 'https://x/v.mkv' }];
};
"#;
        let started = Instant::now();
        let results = run(code, 500).await;
        assert!(started.elapsed() >= Duration::from_millis(400));
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(results.is_empty());
    }
}
