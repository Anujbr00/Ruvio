//! Phase 4 step 5: fetch caches + concurrency semantics.
//!
//! Pins the cache rules ported from `TmdbMetadataService`:
//! Q7-A bounds (unbounded except the 256-capped backdrop
//! cache), Kotlin insert points (successful-but-empty caches
//! where Kotlin caches; failures never cache), and cache-key
//! separation by language and by every setting that changes
//! results. Deliberate divergences from Kotlin are marked
//! where they are asserted (enrichment gate keys, trailer
//! primary-failure non-caching).

use std::sync::Arc;
use std::time::Duration;

use ruvio_metadata::metadata::{
    TmdbEntityKind, TmdbEntityMediaType, TmdbEntityRailType,
};
use ruvio_metadata::settings::TmdbSettings;
use ruvio_metadata::TmdbClient;
use ruvio_net::mock_http::MockHttpClient;
use ruvio_net::CannedResponse;

const KEY: &str = "test-key";

fn u(key: &str, endpoint: &str, query: &str) -> String {
    if query.is_empty() {
        format!("https://api.themoviedb.org/3/{endpoint}?api_key={key}")
    } else {
        format!("https://api.themoviedb.org/3/{endpoint}?api_key={key}&{query}")
    }
}

fn client(mock: Arc<MockHttpClient>) -> TmdbClient<Arc<MockHttpClient>> {
    TmdbClient::with_http(KEY.to_string(), mock)
}

fn count(mock: &MockHttpClient, url: &str) -> usize {
    mock.requests().iter().filter(|r| r.url == url).count()
}

fn ok(body: &str) -> CannedResponse {
    CannedResponse::ok(body)
}

const DETAILS_DE: &str = r#"{"id":42,"title":"Film","overview":"Text","poster_path":"/p.jpg","release_date":"2020-01-01","vote_average":7.5,"genres":[{"id":1,"name":"Drama"}],"production_countries":[{"iso_3166_1":"DE"}],"original_language":"de","runtime":90}"#;
const CREDITS_EMPTY: &str = r#"{"cast":[],"crew":[]}"#;
const IMAGES_EMPTY: &str = r#"{"id":42,"backdrops":[],"logos":[]}"#;
const RELEASE_DATES_US: &str =
    r#"{"id":42,"results":[{"iso_3166_1":"US","release_dates":[{"certification":"PG"}]}]}"#;

/// Registers the movie-42 German routes (details response is
/// the caller's choice so failure/retry tests can swap it).
fn route_movie_de(mock: &MockHttpClient, details: CannedResponse) {
    mock.get(&u(KEY, "movie/42", "language=de"), details);
    mock.get(&u(KEY, "movie/42/credits", "language=de"), ok(CREDITS_EMPTY));
    mock.get(
        &u(KEY, "movie/42/images", "include_image_language=de,en,null"),
        ok(IMAGES_EMPTY),
    );
    mock.get(&u(KEY, "movie/42/release_dates", ""), ok(RELEASE_DATES_US));
}

fn de_settings() -> TmdbSettings {
    TmdbSettings {
        enabled: true,
        language: "de".into(),
        use_more_like_this: false,
        use_trailers: false,
        use_collections: false,
        ..Default::default()
    }
}

const DETAILS_URL_DE: &str =
    "https://api.themoviedb.org/3/movie/42?api_key=test-key&language=de";
const CREDITS_URL_DE: &str =
    "https://api.themoviedb.org/3/movie/42/credits?api_key=test-key&language=de";

#[tokio::test]
async fn enrichment_cache_hit_skips_refetch() {
    let mock = Arc::new(MockHttpClient::new());
    route_movie_de(&mock, ok(DETAILS_DE));
    let client = client(mock.clone());
    let settings = de_settings();

    let first = client
        .fetch_enrichment("42", "movie", "de", &settings)
        .await
        .expect("enrichment");
    assert_eq!(first.localized_title.as_deref(), Some("Film"));

    let second = client
        .fetch_enrichment("42", "movie", "de", &settings)
        .await
        .expect("cached enrichment");
    assert_eq!(first, second);
    assert_eq!(count(&mock, DETAILS_URL_DE), 1, "details fetched once");
    assert_eq!(count(&mock, CREDITS_URL_DE), 1, "credits fetched once");
}

#[tokio::test]
async fn failed_enrichment_is_not_cached_and_retries() {
    let mock = Arc::new(MockHttpClient::new());
    route_movie_de(&mock, CannedResponse::connect_error());
    let client = client(mock.clone());
    let settings = de_settings();

    // Details fetch fails -> enrichment is None and NOT cached.
    assert!(
        client
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_none()
    );
    assert_eq!(count(&mock, DETAILS_URL_DE), 1);

    // Backend fixed: the retry re-requests (no stale failure).
    mock.get(DETAILS_URL_DE, ok(DETAILS_DE));
    let retried = client
        .fetch_enrichment("42", "movie", "de", &settings)
        .await
        .expect("retry succeeds");
    assert_eq!(retried.localized_title.as_deref(), Some("Film"));
    assert_eq!(count(&mock, DETAILS_URL_DE), 2, "retry re-requested");

    // And the success is cached from here on.
    assert!(
        client
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, DETAILS_URL_DE), 2);
}

#[tokio::test]
async fn blank_or_bad_key_leaves_no_stale_failure() {
    // Removed key: a blank-key client issues no requests at
    // all and caches nothing; restoring a key (a configured
    // client over the same transport) fetches fresh.
    let mock = Arc::new(MockHttpClient::new());
    route_movie_de(&mock, ok(DETAILS_DE));
    let settings = de_settings();

    let blank = TmdbClient::with_http(String::new(), mock.clone());
    assert!(
        blank
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_none()
    );
    assert!(mock.requests().is_empty(), "blank key never requests");

    let configured = client(mock.clone());
    assert!(
        configured
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_some()
    );

    // Changed key: the client holds its key at construction
    // (step 1/2 design), so a key change is a new client with
    // empty caches by construction. Within one client, a
    // rejected key (401) must not stick: once the route accepts
    // the key, the same client succeeds on retry.
    let mock2 = Arc::new(MockHttpClient::new());
    let bad_details = u("badkey", "movie/42", "language=de");
    mock2.get(&bad_details, CannedResponse::text(401, "bad key"));
    mock2.get(
        &u("badkey", "movie/42/credits", "language=de"),
        ok(CREDITS_EMPTY),
    );
    mock2.get(
        &u("badkey", "movie/42/images", "include_image_language=de,en,null"),
        ok(IMAGES_EMPTY),
    );
    mock2.get(&u("badkey", "movie/42/release_dates", ""), ok(RELEASE_DATES_US));
    let bad_client = TmdbClient::with_http("badkey".to_string(), mock2.clone());

    assert!(
        bad_client
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_none()
    );
    assert_eq!(count(&mock2, &bad_details), 1);

    mock2.get(&bad_details, ok(DETAILS_DE));
    assert!(
        bad_client
            .fetch_enrichment("42", "movie", "de", &settings)
            .await
            .is_some(),
        "corrected key succeeds on the same client (failure was not cached)"
    );
    assert_eq!(count(&mock2, &bad_details), 2);
}

#[tokio::test]
async fn enrichment_cache_keys_separate_language() {
    let mock = Arc::new(MockHttpClient::new());
    route_movie_de(&mock, ok(DETAILS_DE));
    // de-DE variants (distinct language tag incl. region).
    mock.get(
        &u(KEY, "movie/42", "language=de-DE"),
        ok(r#"{"id":42,"title":"Film DE","overview":"Text","poster_path":"/p.jpg","release_date":"2020-01-01","vote_average":7.5,"genres":[{"id":1,"name":"Drama"}],"production_countries":[{"iso_3166_1":"DE"}]}"#),
    );
    mock.get(
        &u(KEY, "movie/42/credits", "language=de-DE"),
        ok(CREDITS_EMPTY),
    );
    mock.get(
        &u(
            KEY,
            "movie/42/images",
            "include_image_language=de,de-DE,en,null",
        ),
        ok(IMAGES_EMPTY),
    );
    let client = client(mock.clone());
    let de_url = u(KEY, "movie/42", "language=de");
    let de_de_url = u(KEY, "movie/42", "language=de-DE");

    let de = de_settings();
    let mut de_de = de_settings();
    de_de.language = "de-DE".into();

    let first = client
        .fetch_enrichment("42", "movie", "de", &de)
        .await
        .expect("de enrichment");
    let second = client
        .fetch_enrichment("42", "movie", "de-DE", &de_de)
        .await
        .expect("de-DE enrichment");
    assert_eq!(first.localized_title.as_deref(), Some("Film"));
    assert_eq!(second.localized_title.as_deref(), Some("Film DE"));

    // Repeating de hits the de entry, not the de-DE one.
    let third = client
        .fetch_enrichment("42", "movie", "de", &de)
        .await
        .expect("de enrichment cached");
    assert_eq!(third.localized_title.as_deref(), Some("Film"));
    assert_eq!(count(&mock, &de_url), 1);
    assert_eq!(count(&mock, &de_de_url), 1);
}

#[tokio::test]
async fn enrichment_cache_keys_separate_settings_gates() {
    // Kotlin's enrichmentCache key omits the use* gates, so a
    // cached enrichment built with moreLikeThis off is served
    // for moreLikeThis on (and vice versa). Step-5 divergence:
    // Rust keys include the gates that change the contents.
    let mock = Arc::new(MockHttpClient::new());
    route_movie_de(&mock, ok(DETAILS_DE));
    let mlt_url = u(KEY, "movie/42/recommendations", "language=de");
    mock.get(
        &mlt_url,
        ok(r#"{"page":1,"total_pages":1,"total_results":1,"results":[{"id":900,"media_type":"movie","title":"Rec One","poster_path":"/r1.jpg","release_date":"2021-01-01"}]}"#),
    );
    let client = client(mock.clone());

    let off = de_settings();
    let fetched_off = client
        .fetch_enrichment("42", "movie", "de", &off)
        .await
        .expect("mlt off enrichment");
    assert!(fetched_off.more_like_this.is_empty());
    assert_eq!(count(&mock, DETAILS_URL_DE), 1);
    assert_eq!(count(&mock, &mlt_url), 0);

    let mut on = de_settings();
    on.use_more_like_this = true;
    let fetched_on = client
        .fetch_enrichment("42", "movie", "de", &on)
        .await
        .expect("mlt on enrichment");
    assert_eq!(fetched_on.more_like_this.len(), 1);
    assert_eq!(
        count(&mock, DETAILS_URL_DE),
        2,
        "gate toggle must not serve the other gate's cached enrichment"
    );
    assert_eq!(count(&mock, &mlt_url), 1);

    // Same gates again: fully cached.
    assert!(
        client
            .fetch_enrichment("42", "movie", "de", &on)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, DETAILS_URL_DE), 2);
    assert_eq!(count(&mock, &mlt_url), 1);
}

fn backdrop_body(id: i64, file: &str) -> String {
    format!(r#"{{"id":{id},"backdrops":[{{"file_path":"{file}","iso_639_1":"de"}}],"logos":[]}}"#)
}

fn backdrop_url(id: i64) -> String {
    u(
        KEY,
        &format!("movie/{id}/images"),
        "include_image_language=de,en,null",
    )
}

#[tokio::test]
async fn cancelled_backdrop_fetch_is_not_cached() {
    let mock = Arc::new(MockHttpClient::new());
    let images_url = backdrop_url(555);
    mock.get(
        &images_url,
        ok(&backdrop_body(555, "/bd.jpg")).delay(Duration::from_secs(5)),
    );
    let client = client(mock.clone());

    let spawned_client = client.clone();
    let handle = tokio::spawn(async move {
        spawned_client
            .fetch_localized_backdrop("555", "movie", "de")
            .await
    });
    // Wait until the request is actually in flight, then cancel.
    for _ in 0..500 {
        if count(&mock, &images_url) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(count(&mock, &images_url), 1, "fetch started");
    handle.abort();
    assert!(handle.await.is_err(), "task was cancelled");

    // The cancelled fetch cached nothing: with a fast route the
    // next call re-requests and succeeds.
    mock.get(&images_url, ok(&backdrop_body(555, "/bd.jpg")));
    let backdrop = client
        .fetch_localized_backdrop("555", "movie", "de")
        .await
        .expect("backdrop after cancel");
    assert_eq!(backdrop, "https://image.tmdb.org/t/p/w1280/bd.jpg");
    assert_eq!(count(&mock, &images_url), 2);
}

#[tokio::test]
async fn backdrop_caches_successful_empty_but_not_failure() {
    let mock = Arc::new(MockHttpClient::new());
    let client = client(mock.clone());

    // Successful fetch, no backdrop matches: Kotlin caches the
    // null (negative caching) — mirrored, it is not a failure.
    mock.get(&backdrop_url(600), ok(&backdrop_body(600, "/only-fr.jpg")));
    // iso is "de" in backdrop_body; use an empty backdrops body instead.
    mock.get(
        &backdrop_url(600),
        ok(r#"{"id":600,"backdrops":[],"logos":[]}"#),
    );
    assert!(
        client
            .fetch_localized_backdrop("600", "movie", "de")
            .await
            .is_none()
    );
    assert!(
        client
            .fetch_localized_backdrop("600", "movie", "de")
            .await
            .is_none()
    );
    assert_eq!(count(&mock, &backdrop_url(600)), 1, "empty success cached");

    // Failed fetch: not cached; retry re-requests.
    mock.get(&backdrop_url(601), CannedResponse::connect_error());
    assert!(
        client
            .fetch_localized_backdrop("601", "movie", "de")
            .await
            .is_none()
    );
    assert_eq!(count(&mock, &backdrop_url(601)), 1);
    mock.get(&backdrop_url(601), ok(&backdrop_body(601, "/bd601.jpg")));
    assert_eq!(
        client
            .fetch_localized_backdrop("601", "movie", "de")
            .await
            .as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/bd601.jpg")
    );
    assert_eq!(count(&mock, &backdrop_url(601)), 2);
}

#[tokio::test]
async fn backdrop_cache_bound_evicts_eldest_at_256() {
    // Q7-A: backdrop is the only bounded cache (256, eldest
    // evict — Kotlin linked-map insertion order).
    let mock = Arc::new(MockHttpClient::new());
    let client = client(mock.clone());
    for id in 1000..=1256 {
        mock.get(
            &backdrop_url(id),
            ok(&backdrop_body(id, &format!("/b{id}.jpg"))),
        );
    }
    for id in 1000..=1256 {
        assert!(
            client
                .fetch_localized_backdrop(&id.to_string(), "movie", "de")
                .await
                .is_some()
        );
    }
    // Eldest (1000) was evicted by the 257th insert: re-requested.
    assert!(
        client
            .fetch_localized_backdrop("1000", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &backdrop_url(1000)), 2);
    // Newest (1256) still cached.
    assert!(
        client
            .fetch_localized_backdrop("1256", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &backdrop_url(1256)), 1);
    // Re-inserting 1000 evicted the next-eldest (1001).
    assert!(
        client
            .fetch_localized_backdrop("1001", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &backdrop_url(1001)), 2);
}

#[tokio::test]
async fn person_cache_key_includes_prefer_crew() {
    let mock = Arc::new(MockHttpClient::new());
    let person_url = u(KEY, "person/7001", "language=de");
    mock.get(
        &person_url,
        ok(r#"{"id":7001,"name":"Person Seven","known_for_department":"Acting"}"#),
    );
    // Blank biography triggers the English refetch (de != en);
    // route it so the fetch succeeds cleanly.
    mock.get(
        &u(KEY, "person/7001", "language=en"),
        ok(r#"{"id":7001,"name":"Person Seven","known_for_department":"Acting","biography":"English bio"}"#),
    );
    mock.get(
        &u(KEY, "person/7001/combined_credits", "language=de"),
        ok(r#"{"cast":[{"id":8001,"media_type":"movie","title":"Film A","character":"Hero","poster_path":"/fp.jpg"}],"crew":[]}"#),
    );
    let client = client(mock.clone());
    let settings = TmdbSettings {
        enabled: true,
        language: "de".into(),
        ..Default::default()
    };

    assert!(
        client
            .fetch_person_detail(7001, None, &settings)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &person_url), 1);

    // preferCrew is part of Kotlin's key ("true"/"false"/"auto"):
    // a different preference is a different cache entry.
    assert!(
        client
            .fetch_person_detail(7001, Some(true), &settings)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &person_url), 2);

    // Repeat of the same preference hits its entry.
    assert!(
        client
            .fetch_person_detail(7001, Some(true), &settings)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &person_url), 2);

    assert!(
        client
            .fetch_person_detail(7001, Some(false), &settings)
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &person_url), 3);
}

#[tokio::test]
async fn entity_rail_failure_is_not_cached() {
    let mock = Arc::new(MockHttpClient::new());
    let discover_url = u(
        KEY,
        "discover/movie",
        "language=de&page=1&sort_by=popularity.desc&with_companies=99",
    );
    mock.get(&discover_url, CannedResponse::connect_error());
    let client = client(mock.clone());

    let failed = client
        .fetch_entity_rail_page(
            TmdbEntityKind::Company,
            99,
            TmdbEntityMediaType::Movie,
            TmdbEntityRailType::Popular,
            "de",
            1,
        )
        .await;
    assert!(failed.items.is_empty());
    assert!(!failed.has_more);
    assert_eq!(count(&mock, &discover_url), 1);

    mock.get(
        &discover_url,
        ok(r#"{"page":1,"total_pages":1,"results":[{"id":9001,"media_type":"movie","title":"One","poster_path":"/p.jpg","release_date":"2018-01-01"}]}"#),
    );
    let retried = client
        .fetch_entity_rail_page(
            TmdbEntityKind::Company,
            99,
            TmdbEntityMediaType::Movie,
            TmdbEntityRailType::Popular,
            "de",
            1,
        )
        .await;
    assert_eq!(retried.items.len(), 1, "retry re-requested and mapped");
    assert_eq!(count(&mock, &discover_url), 2);
}

#[tokio::test]
async fn entity_browse_result_is_cached() {
    let mock = Arc::new(MockHttpClient::new());
    let company_url = u(KEY, "company/4004", "");
    mock.get(
        &company_url,
        ok(r#"{"id":4004,"name":"Co Four","logo_path":"/co.png","origin_country":"US","headquarters":"LA","description":"d"}"#),
    );
    let popular_url = u(
        KEY,
        "discover/movie",
        "language=en-US&page=1&sort_by=popularity.desc&with_companies=4004",
    );
    mock.get(
        &popular_url,
        ok(r#"{"page":1,"total_pages":1,"results":[{"id":9001,"media_type":"movie","title":"One","poster_path":"/p.jpg","release_date":"2018-01-01"}]}"#),
    );
    // Remaining rails answer empty (dropped).
    for (endpoint, sort) in [
        (
            "discover/movie",
            "vote_average.desc&vote_count.gte=200",
        ),
        ("discover/movie", "primary_release_date.desc"),
        ("discover/tv", "popularity.desc"),
        (
            "discover/tv",
            "vote_average.desc&vote_count.gte=200",
        ),
        ("discover/tv", "first_air_date.desc"),
    ] {
        mock.get(
            &u(
                KEY,
                endpoint,
                &format!("language=en-US&page=1&sort_by={sort}&with_companies=4004"),
            ),
            ok(r#"{"page":1,"total_pages":1,"results":[]}"#),
        );
    }
    let client = client(mock.clone());
    let settings = TmdbSettings {
        enabled: true,
        language: "en-US".into(),
        ..Default::default()
    };

    let first = client
        .fetch_entity_browse(TmdbEntityKind::Company, 4004, "movie", None, &settings)
        .await
        .expect("browse data");
    assert_eq!(first.header.name, "Co Four");
    assert_eq!(first.rails.len(), 1);
    assert_eq!(count(&mock, &company_url), 1);
    assert_eq!(count(&mock, &popular_url), 1);

    let second = client
        .fetch_entity_browse(TmdbEntityKind::Company, 4004, "movie", None, &settings)
        .await
        .expect("cached browse data");
    assert_eq!(first, second);
    assert_eq!(count(&mock, &company_url), 1, "browse cache hit: no header refetch");
    assert_eq!(
        count(&mock, &popular_url),
        1,
        "browse cache hit: no rail refetch"
    );
}

// ---------- step-5 fix: per-request effective key + cache stamps ----------

use ruvio_metadata::settings::TmdbSettingsRepository;
use ruvio_storage::{InMemorySecureStore, MemoryStore, SecureStore as _};

fn settings_repo(
    secure: &Arc<InMemorySecureStore>,
    pid: i64,
    bundled: &str,
) -> TmdbSettingsRepository {
    TmdbSettingsRepository::new(
        Arc::new(MemoryStore::new()),
        secure.clone() as Arc<dyn ruvio_storage::SecureStore>,
        pid,
        bundled.to_string(),
    )
}

fn backdrop_url_for(key: &str, id: i64) -> String {
    u(
        key,
        &format!("movie/{id}/images"),
        "include_image_language=de,en,null",
    )
}

#[tokio::test]
async fn profile_switch_uses_new_profiles_key() {
    let secure = Arc::new(InMemorySecureStore::default());
    secure.put("tmdb_api_key_1", "K1").await.unwrap();
    secure.put("tmdb_api_key_2", "K2").await.unwrap();
    let mock = Arc::new(MockHttpClient::new());
    mock.get(&backdrop_url_for("K1", 801), ok(&backdrop_body(801, "/b801.jpg")));
    mock.get(&backdrop_url_for("K2", 802), ok(&backdrop_body(802, "/b802.jpg")));

    // Profile 1's client (app rebuilds on switch: new repo).
    let client1 = TmdbClient::with_settings_http(
        settings_repo(&secure, 1, "bundled"),
        mock.clone(),
    );
    assert_eq!(
        client1
            .fetch_localized_backdrop("801", "movie", "de")
            .await
            .as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/b801.jpg")
    );

    // After the switch, requests carry profile 2's key only.
    let client2 = TmdbClient::with_settings_http(
        settings_repo(&secure, 2, "bundled"),
        mock.clone(),
    );
    assert_eq!(
        client2
            .fetch_localized_backdrop("802", "movie", "de")
            .await
            .as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/b802.jpg")
    );

    let urls: Vec<String> = mock.requests().iter().map(|r| r.url.clone()).collect();
    assert!(urls[0].contains("api_key=K1"), "{urls:?}");
    assert!(urls[1].contains("api_key=K2"), "{urls:?}");
    assert!(
        urls[1..].iter().all(|u| !u.contains("api_key=K1")),
        "no later request may use the old profile's key: {urls:?}"
    );
}

#[tokio::test]
async fn key_removal_takes_effect_on_next_request_without_rebuild() {
    let secure = Arc::new(InMemorySecureStore::default());
    secure.put("tmdb_api_key_1", "K1").await.unwrap();
    let mock = Arc::new(MockHttpClient::new());
    mock.get(&backdrop_url_for("K1", 900), ok(&backdrop_body(900, "/b900.jpg")));
    mock.get(
        &backdrop_url_for("bundled-key", 900),
        ok(&backdrop_body(900, "/b900.jpg")),
    );
    mock.get(
        &backdrop_url_for("bundled-key", 901),
        ok(&backdrop_body(901, "/b901.jpg")),
    );
    let client = TmdbClient::with_settings_http(
        settings_repo(&secure, 1, "bundled-key"),
        mock.clone(),
    );

    assert!(
        client
            .fetch_localized_backdrop("900", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &backdrop_url_for("K1", 900)), 1);

    // Remove the personal key: same client, next requests must
    // use the bundled fallback — even for the just-cached id
    // (its cache entry is stamp-mismatched and unreachable).
    secure.remove("tmdb_api_key_1").await.unwrap();
    assert!(
        client
            .fetch_localized_backdrop("901", "movie", "de")
            .await
            .is_some()
    );
    assert!(
        client
            .fetch_localized_backdrop("900", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(
        count(&mock, &backdrop_url_for("K1", 900)),
        1,
        "no later request used the removed key"
    );
    assert_eq!(count(&mock, &backdrop_url_for("bundled-key", 900)), 1);
    assert_eq!(count(&mock, &backdrop_url_for("bundled-key", 901)), 1);
}

#[tokio::test]
async fn inflight_fetch_does_not_refill_cache_after_key_removal() {
    let secure = Arc::new(InMemorySecureStore::default());
    secure.put("tmdb_api_key_1", "K1").await.unwrap();
    let mock = Arc::new(MockHttpClient::new());
    let k1_url = backdrop_url_for("K1", 700);
    mock.get(
        &k1_url,
        ok(&backdrop_body(700, "/bd700.jpg")).delay(Duration::from_millis(300)),
    );
    let client = TmdbClient::with_settings_http(
        settings_repo(&secure, 1, "bundled"),
        mock.clone(),
    );

    // Start a fetch under K1; remove the key mid-flight.
    let spawned = client.clone();
    let handle = tokio::spawn(async move {
        spawned.fetch_localized_backdrop("700", "movie", "de").await
    });
    for _ in 0..500 {
        if count(&mock, &k1_url) == 1 {
            break;
        }
        tokio::task::yield_now().await;
    }
    assert_eq!(count(&mock, &k1_url), 1, "in-flight fetch started under K1");
    secure.remove("tmdb_api_key_1").await.unwrap();

    // The in-flight caller still receives its result...
    let inflight = handle.await.expect("task finished");
    assert_eq!(
        inflight.as_deref(),
        Some("https://image.tmdb.org/t/p/w1280/bd700.jpg")
    );

    // ...but nothing was cached: restoring K1 and fetching the
    // same id re-requests instead of serving the in-flight entry.
    secure.put("tmdb_api_key_1", "K1").await.unwrap();
    mock.get(&k1_url, ok(&backdrop_body(700, "/bd700.jpg")));
    assert!(
        client
            .fetch_localized_backdrop("700", "movie", "de")
            .await
            .is_some()
    );
    assert_eq!(count(&mock, &k1_url), 2, "in-flight result must not refill the cache");
}
