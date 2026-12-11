use worker::wasm_bindgen::JsCast;
use worker::wasm_bindgen::JsValue;
use worker::*;

const DEFAULT_TZ: &str = "America/Chicago";
const DEFAULT_SCHEDULE_HOUR: i64 = 21;
const DEFAULT_NTFY_TITLE: &str = "Will-be-done: unfinished tasks";
const DEFAULT_NTFY_PRIORITY: i64 = 3;
const DEFAULT_WBD_STATE: &str = "todo";

struct Config {
    server_url: String,
    space_id: String,
    api_token: String,
    ntfy_topic: String,
    ntfy_url: String,
    tz_name: String,
    schedule_hour: i64,
    ntfy_title: String,
    ntfy_priority: i64,
    wbd_state: String,
}

impl Config {
    fn from_env(env: &Env) -> Result<Self> {
        let schedule_hour = match binding(env, "SCHEDULE_HOUR") {
            Some(v) => bounded_int(&v, 0, 23)
                .ok_or_else(|| Error::RustError("SCHEDULE_HOUR must be 0-23".into()))?,
            None => DEFAULT_SCHEDULE_HOUR,
        };
        let ntfy_priority = match binding(env, "NTFY_PRIORITY") {
            Some(v) => bounded_int(&v, 1, 5)
                .ok_or_else(|| Error::RustError("NTFY_PRIORITY must be 1-5".into()))?,
            None => DEFAULT_NTFY_PRIORITY,
        };
        let required = |name: &str| {
            binding(env, name).ok_or_else(|| Error::RustError(format!("{name} is not set")))
        };
        Ok(Self {
            server_url: required("WBD_SERVER_URL")?,
            space_id: required("WBD_SPACE_ID")?,
            api_token: required("WBD_API_TOKEN")?,
            ntfy_topic: required("NTFY_TOPIC")?,
            ntfy_url: required("NTFY_URL")?,
            tz_name: binding(env, "TZ_NAME").unwrap_or_else(|| DEFAULT_TZ.to_string()),
            schedule_hour,
            ntfy_title: binding(env, "NTFY_TITLE")
                .unwrap_or_else(|| DEFAULT_NTFY_TITLE.to_string()),
            ntfy_priority,
            wbd_state: binding(env, "WBD_STATE").unwrap_or_else(|| DEFAULT_WBD_STATE.to_string()),
        })
    }
}

// workerd binds an unset fromEnvironment variable as a null binding, and
// worker-rust's Env::var turns that into an uncatchable critical error: the
// wasm instance aborts and workerd logs nothing short of --verbose. probe the
// raw binding first, so a declared-but-unset variable falls back like an
// absent one. absent and null both mean unset
fn binding(env: &Env, name: &str) -> Option<String> {
    let value = js_sys::Reflect::get(env, &JsValue::from_str(name)).ok()?;
    if value.is_null() || value.is_undefined() {
        return None;
    }
    env.var(name).ok().map(|v| v.to_string())
}

fn bounded_int(s: &str, min: i64, max: i64) -> Option<i64> {
    s.trim().parse().ok().filter(|n| (min..=max).contains(n))
}

// percent-encode everything outside the RFC 3986 unreserved set, so
// operator-set values can't break the query string
fn encode_query_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// bounded, char-boundary-safe slice of `s` for error messages; response
// bodies can be large or multi-byte
fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let truncated: String = s.chars().take(max_chars).collect();
    format!("{truncated}…")
}

// the `#[event(scheduled)]` glue discards the handler's `Result`, so the
// only way an error reaches workerd's cron scheduler — which retries an
// occurrence whose handler threw — is a JS exception. log first so the
// documented troubleshooting message appears even across retries
fn fail(msg: impl std::fmt::Display) -> ! {
    let msg = msg.to_string();
    console_error!("{msg}");
    worker::wasm_bindgen::throw_val(JsValue::from(js_sys::Error::new(&msg)));
}

// cron fires hourly; the check runs when local time in TZ_NAME reaches
// SCHEDULE_HOUR. intl resolves the timezone (and DST), so any IANA zone works
#[event(scheduled)]
async fn scheduled(event: ScheduledEvent, env: Env, _ctx: ScheduleContext) {
    let config = match Config::from_env(&env) {
        Ok(config) => config,
        Err(e) => fail(format!("config error: {e}")),
    };
    let ts_secs = (event.schedule() / 1000.0).floor() as i64;
    let (date, hour) = match local_time(ts_secs, &config.tz_name) {
        Ok(v) => v,
        Err(e) => fail(format!("invalid TZ_NAME {:?}: {e}", config.tz_name)),
    };
    if hour != config.schedule_hour {
        console_log!(
            "skipped: {hour:02}:00 {:?} != {hour_target:02}:00",
            config.tz_name,
            hour_target = config.schedule_hour
        );
        return;
    }
    // Throw so the scheduler retries this occurrence with backoff.
    let titles = match fetch_unfinished_titles(&config, &date).await {
        Ok(titles) => titles,
        Err(e) => fail(format!("scheduled check failed: {e}")),
    };
    if titles.is_empty() {
        console_log!("no unfinished tasks for {date}");
        return;
    }
    if let Err(e) = notify_unfinished(&config, &date, &titles).await {
        fail(format!("scheduled check failed: {e}"));
    }
}

// GET today's items in config.wbd_state from will-be-done and return their
// titles; items without a usable title are skipped by parse_item_titles
async fn fetch_unfinished_titles(config: &Config, date: &str) -> Result<Vec<String>> {
    // one line per day recording the effective config, so "which settings is
    // this worker actually running with?" is answerable from the journal
    console_log!(
        "checking {date}: api={}/spaces/{} state={} tz={}",
        config.server_url,
        config.space_id,
        config.wbd_state,
        config.tz_name
    );

    let api_url = format!(
        "{}/api/v1/spaces/{}/daily-lists/{}/items?state={}",
        config.server_url.trim_end_matches('/'),
        config.space_id,
        date,
        encode_query_component(&config.wbd_state)
    );

    let api_headers = Headers::new();
    api_headers.set("Authorization", &format!("Bearer {}", config.api_token))?;

    let mut api_init = RequestInit::new();
    api_init.with_method(Method::Get).with_headers(api_headers);

    let api_request = Request::new_with_init(&api_url, &api_init)?;
    let mut api_response = Fetch::Request(api_request).send().await?;

    let body = api_response.text().await?;
    let status = api_response.status_code();
    if !(200..300).contains(&status) {
        return Err(Error::RustError(format!(
            "will-be-done API returned {status}: {}",
            truncate(&body, 200)
        )));
    }

    let (total, titles) = parse_item_titles(&body)
        .ok_or_else(|| Error::RustError("could not parse will-be-done response".into()))?;
    if total != titles.len() {
        console_log!(
            "dropped {} of {total} item(s) for {date}: no title",
            total - titles.len()
        );
    }
    Ok(titles)
}

// POST the alert to ntfy: the count in the message header, one line per title
async fn notify_unfinished(config: &Config, date: &str, titles: &[String]) -> Result<()> {
    let mut message = format!("Remaining tasks for today ({}):\n", titles.len());
    for title in titles {
        message.push_str("- ");
        message.push_str(title);
        message.push('\n');
    }

    let ntfy_url = format!(
        "{}/{}",
        config.ntfy_url.trim_end_matches('/'),
        config.ntfy_topic
    );

    let ntfy_headers = Headers::new();
    ntfy_headers.set("Content-Type", "text/plain; charset=utf-8")?;
    ntfy_headers.set("Title", &config.ntfy_title)?;
    ntfy_headers.set("X-Priority", &config.ntfy_priority.to_string())?;

    let mut ntfy_init = RequestInit::new();
    ntfy_init
        .with_method(Method::Post)
        .with_headers(ntfy_headers)
        .with_body(Some(JsValue::from_str(&message)));

    let ntfy_request = Request::new_with_init(&ntfy_url, &ntfy_init)?;
    let mut ntfy_response = Fetch::Request(ntfy_request).send().await?;

    let status = ntfy_response.status_code();
    if !(200..300).contains(&status) {
        // bodies are only read on failure; they usually carry the reason
        let body = ntfy_response.text().await.unwrap_or_default();
        return Err(Error::RustError(format!(
            "ntfy returned {status}: {}",
            truncate(&body, 200)
        )));
    }

    console_log!(
        "notified about {} unfinished tasks for {date}",
        titles.len()
    );
    Ok(())
}

// total item count plus the titles of the items that have one; an item
// without a usable title is skipped rather than discarding the whole alert
fn parse_item_titles(body: &str) -> Option<(usize, Vec<String>)> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let items = value.get("items")?.as_array()?;
    let total = items.len();
    let mut titles = Vec::with_capacity(total);
    for item in items {
        if let Some(title) = item.get("title").and_then(|t| t.as_str()) {
            titles.push(title.to_string());
        }
    }
    Some((total, titles))
}

// local date ("YYYY-MM-DD") and hour (0-23) in `tz`
fn local_time(ts_secs: i64, tz: &str) -> Result<(String, i64)> {
    let intl =
        js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("Intl")).map_err(js_error)?;
    let ctor = js_sys::Reflect::get(&intl, &JsValue::from_str("DateTimeFormat"))
        .map_err(js_error)?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| Error::RustError("Intl.DateTimeFormat is unavailable".into()))?;

    let locales = js_sys::Array::new();
    locales.push(&JsValue::from_str("en"));
    let opts = js_sys::Object::new();
    js_sys::Reflect::set(
        &opts,
        &JsValue::from_str("timeZone"),
        &JsValue::from_str(tz),
    )
    .map_err(js_error)?;
    js_sys::Reflect::set(
        &opts,
        &JsValue::from_str("hourCycle"),
        &JsValue::from_str("h23"),
    )
    .map_err(js_error)?;

    // request every component explicitly: the locale's default pattern is
    // date-only on current engines (workerd's V8 and JSC alike), and giving
    // time options alone drops the date parts, so neither default works
    for (key, value) in [
        ("year", "numeric"),
        ("month", "2-digit"),
        ("day", "2-digit"),
        ("hour", "2-digit"),
        ("minute", "2-digit"),
        ("second", "2-digit"),
    ] {
        js_sys::Reflect::set(&opts, &JsValue::from_str(key), &JsValue::from_str(value))
            .map_err(js_error)?;
    }

    let args = js_sys::Array::new();
    args.push(&locales);
    args.push(&opts);
    let fmt = js_sys::Reflect::construct(&ctor, &args).map_err(js_error)?;

    let date = js_sys::Date::new(&JsValue::from_f64(ts_secs as f64 * 1_000.0));
    let format_to_parts = js_sys::Reflect::get(&fmt, &JsValue::from_str("formatToParts"))
        .map_err(js_error)?
        .dyn_into::<js_sys::Function>()
        .map_err(|_| Error::RustError("Intl.DateTimeFormat#formatToParts is unavailable".into()))?;
    let parts_arr = format_to_parts
        .call1(&fmt, &date)
        .map_err(js_error)?
        .dyn_into::<js_sys::Array>()
        .map_err(|_| Error::RustError("formatToParts did not return an array".into()))?;

    // collect (type, value) pairs; interpreting them is pure
    let mut parts = Vec::with_capacity(parts_arr.length() as usize);
    for i in 0..parts_arr.length() {
        let part = parts_arr.get(i);
        let ty = js_sys::Reflect::get(&part, &JsValue::from_str("type"))
            .map_err(js_error)?
            .as_string()
            .unwrap_or_default();
        let val = js_sys::Reflect::get(&part, &JsValue::from_str("value"))
            .map_err(js_error)?
            .as_string()
            .unwrap_or_default();
        parts.push((ty, val));
    }
    local_time_from_parts(&parts)
}

// intl formatToParts output -> ("YYYY-MM-DD", hour 0-23)
fn local_time_from_parts(parts: &[(String, String)]) -> Result<(String, i64)> {
    let (mut year, mut month, mut day, mut hour): (
        Option<i64>,
        Option<i64>,
        Option<i64>,
        Option<i64>,
    ) = (None, None, None, None);
    for (ty, val) in parts {
        match ty.as_str() {
            "year" => year = val.parse().ok(),
            "month" => month = val.parse().ok(),
            "day" => day = val.parse().ok(),
            "hour" => hour = val.parse().ok(),
            _ => {}
        }
    }

    let year = year.ok_or_else(|| Error::RustError("Intl did not return a year".into()))?;
    let month = month.ok_or_else(|| Error::RustError("Intl did not return a month".into()))?;
    let day = day.ok_or_else(|| Error::RustError("Intl did not return a day".into()))?;
    let hour = hour.ok_or_else(|| Error::RustError("Intl did not return an hour".into()))?;
    Ok((format!("{year:04}-{month:02}-{day:02}"), hour))
}

fn js_error(v: JsValue) -> Error {
    if let Ok(err) = v.clone().dyn_into::<js_sys::Error>() {
        return Error::from(err);
    }
    Error::RustError(v.as_string().unwrap_or_else(|| format!("{v:?}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_int_validates_range() {
        assert_eq!(bounded_int("21", 0, 23), Some(21));
        assert_eq!(bounded_int("0", 0, 23), Some(0));
        assert_eq!(bounded_int("23", 0, 23), Some(23));
        assert_eq!(bounded_int("24", 0, 23), None);
        assert_eq!(bounded_int("-1", 0, 23), None);
        assert_eq!(bounded_int("nope", 0, 23), None);
        assert_eq!(bounded_int(" 7 ", 0, 23), Some(7));
    }

    #[test]
    fn parses_item_titles() {
        let body = r#"{"items":[{"title":"write docs"},{"title":"ship"}]}"#;
        assert_eq!(
            parse_item_titles(body),
            Some((2, vec!["write docs".to_string(), "ship".to_string()]))
        );
        assert_eq!(parse_item_titles(r#"{"items":[]}"#), Some((0, vec![])));
        assert_eq!(parse_item_titles("not json"), None);
        assert_eq!(parse_item_titles(r#"{"other":1}"#), None);
    }

    #[test]
    fn skips_items_without_a_title() {
        let body =
            r#"{"items":[{"title":"keep"},{},{"title":null},{"title":5},{"title":"also keep"}]}"#;
        assert_eq!(
            parse_item_titles(body),
            Some((5, vec!["keep".to_string(), "also keep".to_string()]))
        );
    }

    #[test]
    fn encodes_query_components() {
        assert_eq!(encode_query_component("todo"), "todo");
        assert_eq!(encode_query_component("done"), "done");
        assert_eq!(encode_query_component("in progress"), "in%20progress");
        assert_eq!(encode_query_component("a&b=c?"), "a%26b%3Dc%3F");
        assert_eq!(encode_query_component("a-b_c.d~e"), "a-b_c.d~e");
    }

    fn parts(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(ty, val)| (ty.to_string(), val.to_string()))
            .collect()
    }

    #[test]
    fn formats_local_time_from_parts() {
        let parts = parts(&[
            ("year", "2026"),
            ("month", "12"),
            ("day", "10"),
            ("hour", "13"),
        ]);
        assert_eq!(
            local_time_from_parts(&parts).ok(),
            Some(("2026-12-10".to_string(), 13))
        );
    }

    #[test]
    fn local_time_from_parts_rejects_incomplete_output() {
        assert!(local_time_from_parts(&parts(&[("year", "2026")])).is_err());
        assert!(local_time_from_parts(&[]).is_err());
    }
}
