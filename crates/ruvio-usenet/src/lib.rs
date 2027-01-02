//! Usenet support for Ruvio (backend port of `features/usenet`).
//!
//! - Newznab protocol + client with per-indexer state/cooldowns.
//! - Release parsing (hardened XML), language tags, date parsing.
//! - Engine sidecar client (loopback HTTP protocol 1) — engine process
//!   hosting is supplied by the platform layer via [`UsenetEngineHost`].

pub mod client;
pub mod dates;
pub mod languages;
pub mod protocol;
pub mod sidecar;
pub mod sources;
pub mod urls;
pub mod xml;

pub use client::{
    IndexerCooldownError, IndexerHttpError, IndexerStatsSink, NewznabClient, NewznabIndexerState,
    NewznabIndexerStates, NoopStatsSink, RequestOutcome, UsenetIndexerProblem, UsenetIndexerStatus,
    UserAgentFn,
};
pub use protocol::{
    filter_query_results, id_results_of, matches as release_matches, pack_seasons, releases as parse_releases,
    require_search_answer, same_name as same_release_name, search_url, series_results_of,
    throw_if_known_error, without_namesake_releases, NewznabCapabilities, NewznabPage,
    NewznabQuotaError, NewznabAuthError, NewznabUnsupportedSearchError, UsenetEpisodeFacts,
    UsenetNamesake, UsenetRelease, UsenetSearchRequest,
};
pub use sidecar::{
    engine_stream_url, nzb_headers, EnginePorts, Prepared, PreparationError, PreparationFailure,
    UsenetEngineHost, UsenetSidecar,
};
pub use sources::{
    UsenetIndexer, UsenetIndexerMetadata, UsenetProvider, UsenetSearchMode, UsenetSort,
    DEFAULT_INDEXER_RESULTS, MAX_INDEXER_RESULTS, UNLIMITED_RESULTS,
};
pub use xml::{parse as parse_xml, UsenetXmlElement, XmlNode};
