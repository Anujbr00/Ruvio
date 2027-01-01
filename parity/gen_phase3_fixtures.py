#!/usr/bin/env python3
"""Generate Phase 3 parity fixture inputs (expected=null; CI fills).
Run: python3 parity/gen_phase3_fixtures.py  (idempotent overwrite)"""
import json, pathlib

ROOT = pathlib.Path(__file__).parent / "fixtures"
NOW = 1704844800000  # 2024-01-10T00:00:00Z
TODAY = "2024-01-10"

def write(module, case, input_obj):
    d = ROOT / module
    d.mkdir(parents=True, exist_ok=True)
    doc = {"expected": None, "input": input_obj}
    text = json.dumps(doc, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
    (d / f"{case}.json").write_text(text + "\n")

def entry(**kw):
    b = {"contentType": "series", "parentMetaId": "tt1", "parentMetaType": "series",
         "videoId": "tt1:1:1", "title": "Show One", "lastPositionMs": 1000,
         "durationMs": 3600000, "lastUpdatedEpochMs": 100000}
    b.update(kw); return b

def ep(**kw):
    b = {"videoId": "tt1:1:1", "seasonNumber": 1, "episodeNumber": 1,
         "title": "Pilot", "releasedDate": "2024-01-01", "available": True}
    b.update(kw); return b

def prec(**kw):
    b = {"content": {"type": "series", "id": "tt1"}, "videoId": "tt1:1:1",
         "seasonNumber": 1, "episodeNumber": 1, "lastUpdatedEpochMs": 100000,
         "lastPositionMs": 5000, "isCompleted": False, "identityKey": "tt1_s1e1"}
    b.update(kw); return b

def wrec(**kw):
    b = {"content": {"type": "series", "id": "tt1"}, "seasonNumber": 1,
         "episodeNumber": 1, "markedAtEpochMs": 90000}
    b.update(kw); return b

def libitem(**kw):
    b = {"id": "tt1", "type": "series", "name": "Show One", "savedAtEpochMs": 1000}
    b.update(kw); return b

def witem(**kw):
    b = {"id": "tt1", "type": "series", "name": "Show One", "markedAtEpochMs": 90000}
    b.update(kw); return b

# ---------------- watching ----------------
write("watching", "completion", {"cases": [
    {"positionMs": 3204000, "durationMs": 3600000, "isEnded": False},
    {"positionMs": 3240000, "durationMs": 3600000, "isEnded": False},
    {"positionMs": 3060000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 85.0},
    {"positionMs": 3060000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": None},
    {"positionMs": 3024000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 85.0},
    {"positionMs": 59000, "durationMs": 60000, "isEnded": True},
    {"positionMs": 121000, "durationMs": 121000, "isEnded": True},
    {"positionMs": 10, "durationMs": 0, "isEnded": True},
    {"positionMs": 100, "durationMs": 0, "isEnded": False},
    {"positionMs": 3420000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 0.0},
    {"positionMs": 3420000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 150.0},
    {"positionMs": 3060000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 150.0},
    {"positionMs": 3564000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 100.0},
    {"positionMs": 3600000, "durationMs": 3600000, "isEnded": False, "contentEndPercent": 100.0},
    {"positionMs": -5, "durationMs": 3600000, "isEnded": False},
    {"positionMs": 1, "durationMs": 3, "isEnded": False},
]})

write("watching", "store-threshold", {"cases": [
    {"positionMs": 999, "durationMs": 3600000},
    {"positionMs": 1000, "durationMs": 3600000},
    {"positionMs": 60000, "durationMs": 60000},
    {"positionMs": 60000, "durationMs": 121000},
    {"positionMs": 0, "durationMs": 3600000},
    {"positionMs": -5, "durationMs": 3600000},
    {"positionMs": 5000, "durationMs": 0},
    {"positionMs": 5000, "durationMs": -100},
]})

write("watching", "released-filter", {"todayIsoDate": TODAY, "nowEpochMs": NOW, "episodes": [
    ep(videoId="tt1:1:1", seasonNumber=1, episodeNumber=1, releasedDate="2024-01-01"),
    ep(videoId="tt1:1:2", seasonNumber=1, episodeNumber=2, releasedDate="2024-01-20"),
    ep(videoId="tt1:0:1", seasonNumber=0, episodeNumber=1, releasedDate="2024-01-01"),
    ep(videoId="tt1:2:1", seasonNumber=2, episodeNumber=1, releasedDate="2024-01-05", available=False),
    ep(videoId="tt1:2:2", seasonNumber=2, episodeNumber=2, releasedDate=None),
    ep(videoId="tt1:2:3", seasonNumber=2, episodeNumber=3, releasedDate="2024-01-09T23:00:00Z"),
    ep(videoId="tt1:1:3", seasonNumber=1, episodeNumber=3, releasedDate="garbage"),
]})

write("watching", "surface-next", {"todayIsoDate": TODAY, "nowEpochMs": NOW, "cases": [
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": "2024-01-20", "showUnairedNextUp": False, "available": True},
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": "2024-01-20", "showUnairedNextUp": True, "available": True},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": "2024-01-05", "showUnairedNextUp": False, "available": True},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": "2024-01-20", "showUnairedNextUp": True, "available": True},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": "2024-01-15", "showUnairedNextUp": True, "available": True},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": None, "showUnairedNextUp": True, "available": True},
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": None, "showUnairedNextUp": False, "available": True},
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": "2024-01-05", "showUnairedNextUp": False, "available": False},
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": "2024-01-20", "showUnairedNextUp": False, "available": False},
    {"watchedSeason": 1, "candidateSeason": 1, "releasedDate": "2024-01-15", "showUnairedNextUp": True, "available": False},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": "2024-01-15", "showUnairedNextUp": True, "available": False},
    {"watchedSeason": 1, "candidateSeason": 2, "releasedDate": "2024-01-25", "showUnairedNextUp": True, "available": False},
    {"watchedSeason": None, "candidateSeason": None, "releasedDate": "2024-01-01", "showUnairedNextUp": False, "available": True},
    {"watchedSeason": 0, "candidateSeason": 2, "releasedDate": "2024-01-20", "showUnairedNextUp": True, "available": True},
]})

write("watching", "days-until", {"cases": [
    {"todayIsoDate": "2024-01-01", "releasedDate": "2024-01-08"},
    {"todayIsoDate": "2024-01-08", "releasedDate": "2024-01-01"},
    {"todayIsoDate": "2024-01-01", "releasedDate": "2024-01-01"},
    {"todayIsoDate": "2024-01-01", "releasedDate": None},
    {"todayIsoDate": "2024-01-01", "releasedDate": "2024-01-03T00:00:00Z"},
    {"todayIsoDate": "2024-01-01", "releasedDate": " garbage 2024-02-01 "},
    {"todayIsoDate": "not-a-date", "releasedDate": "2024-01-01"},
    {"todayIsoDate": "2024-02-28", "releasedDate": "2024-03-01"},
]})

write("watching", "parse-local-date", {"cases": [
    "2024-01-05", " 2024-01-05 ", "2024-01-05T12:00:00Z", "2024-01-05T01:00:00+02:00",
    "2024-01-05T12:00:00", "2023-02-29", "2024-02-29", "Released on 2024-03-05!",
    "12024-01-05", "2024-13-01 and 2024-01-05", "", None,
    "2024-01-05T25:00:00Z", "2024-01-05T12:00:00.123456789Z", "2024-01-05 12:00:00",
]})

write("watching", "aired", {"nowEpochMs": NOW, "cases": [
    "2024-01-10", "2024-01-11", "2024-01-09T23:59:59Z", "2024-01-10T00:00:01Z",
    "2024-01-10T00:00:00", None, "junk", "2024-01-10T02:00:00+02:00",
]})

lc_progress = [
    prec(videoId="tt1:1:2", seasonNumber=1, episodeNumber=2, isCompleted=True, lastUpdatedEpochMs=100),
    prec(videoId="tt1:2:1", seasonNumber=2, episodeNumber=1, isCompleted=True, lastUpdatedEpochMs=50),
    prec(videoId="tt1:1:9", seasonNumber=1, episodeNumber=9, isCompleted=False, lastUpdatedEpochMs=999),
    prec(videoId="tt1:5:5", seasonNumber=None, episodeNumber=5, isCompleted=True, lastUpdatedEpochMs=998),
    prec(content={"type": "movie", "id": "tt1"}, videoId="tt1", seasonNumber=None, episodeNumber=None, isCompleted=True, lastUpdatedEpochMs=997),
]
lc_watched = [
    wrec(seasonNumber=1, episodeNumber=5, markedAtEpochMs=10),
    wrec(seasonNumber=3, episodeNumber=None, markedAtEpochMs=996),
]
write("watching", "latest-completed", {"content": {"type": "series", "id": "tt1"},
    "progressRecords": lc_progress, "watchedRecords": lc_watched, "preferFurthestEpisode": True})
write("watching", "latest-completed-recency", {"content": {"type": "series", "id": "tt1"},
    "progressRecords": lc_progress, "watchedRecords": lc_watched, "preferFurthestEpisode": False})

rfs_records = [
    prec(videoId="tt1:1:1", episodeNumber=1, isCompleted=True, lastUpdatedEpochMs=500, identityKey="tt1_s1e1"),
    prec(videoId="tt1:1:2", episodeNumber=2, isCompleted=False, lastUpdatedEpochMs=300, lastPositionMs=5000, identityKey="tt1_s1e2"),
    prec(videoId="tt1:1:3", episodeNumber=3, isCompleted=False, lastUpdatedEpochMs=300, lastPositionMs=9000, identityKey="tt1_s1e3"),
    prec(videoId="tt1:1:4", episodeNumber=4, isCompleted=True, lastUpdatedEpochMs=300, identityKey="tt1_s1e4"),
    prec(content={"type": "movie", "id": "tt1"}, videoId="mvid", seasonNumber=None, episodeNumber=None, isCompleted=False, lastUpdatedEpochMs=9999, identityKey="mvid"),
]
write("watching", "resume-for-series", {"content": {"type": "series", "id": "tt1"}, "progressRecords": rfs_records})
write("watching", "resume-for-series-open", {"content": {"type": "series", "id": "tt1"},
    "progressRecords": [r for r in rfs_records if not r["isCompleted"]]})

def cw_records(tt1_open_ts, tt1_open_ep):
    return [
        prec(content={"type": "series", "id": "tt1"}, videoId="tt1:1:1", episodeNumber=1, isCompleted=True, lastUpdatedEpochMs=200, identityKey="tt1_s1e1"),
        prec(content={"type": "series", "id": "tt1"}, videoId=f"tt1:1:{tt1_open_ep}", episodeNumber=tt1_open_ep, isCompleted=False, lastUpdatedEpochMs=tt1_open_ts, lastPositionMs=100, identityKey=f"tt1_s1e{tt1_open_ep}"),
        prec(content={"type": "series", "id": "tt2"}, videoId="tt2:2:1", seasonNumber=2, episodeNumber=1, isCompleted=False, lastUpdatedEpochMs=100, identityKey="tt2_s2e1"),
        prec(content={"type": "series", "id": "tt2"}, videoId="tt2:2:1", seasonNumber=2, episodeNumber=1, isCompleted=True, lastUpdatedEpochMs=200, identityKey="tt2_s2e1"),
        prec(content={"type": "series", "id": "tt3"}, videoId="tt3:1:1", isCompleted=False, lastUpdatedEpochMs=50, identityKey="tt3_s1e1"),
        prec(content={"type": "movie", "id": "m1"}, videoId="m1vid", seasonNumber=None, episodeNumber=None, isCompleted=False, lastUpdatedEpochMs=400, identityKey="m1vid"),
        prec(content={"type": "movie", "id": "m2"}, videoId="m2vid", seasonNumber=None, episodeNumber=None, isCompleted=True, lastUpdatedEpochMs=500, identityKey="m2vid"),
        prec(content={"type": "movie", "id": "tt4"}, videoId="tt4:1:1", episodeNumber=1, isCompleted=False, lastUpdatedEpochMs=450, identityKey="tt4_s1e1"),
    ]

write("watching", "continue-watching-selection", {"progressRecords": cw_records(300, 2), "preferFurthestEpisode": True})
write("watching", "continue-watching-selection-recency", {"progressRecords": cw_records(100, 2), "preferFurthestEpisode": False})

base_eps = [
    ep(videoId="tt1:1:2", seasonNumber=1, episodeNumber=2, releasedDate="2024-01-03"),
    ep(videoId="tt1:1:1", seasonNumber=1, episodeNumber=1, releasedDate="2024-01-01"),
    ep(videoId="tt1:2:1", seasonNumber=2, episodeNumber=1, releasedDate="2024-01-08"),
    ep(videoId="tt1:0:1", seasonNumber=0, episodeNumber=1, releasedDate="2024-01-02"),
    ep(videoId="tt1:1:3", seasonNumber=1, episodeNumber=3, releasedDate="2024-01-20"),
    ep(videoId="tt1:2:2", seasonNumber=2, episodeNumber=2, releasedDate="2024-01-15"),
]
def nra(case, season, episode, unaired=False, eps=None):
    write("watching", case, {"content": {"type": "series", "id": "tt1"},
        "episodes": eps if eps is not None else base_eps,
        "seasonNumber": season, "episodeNumber": episode,
        "todayIsoDate": TODAY, "nowEpochMs": NOW, "showUnairedNextUp": unaired})

nra("next-released-after", 1, 1)
nra("next-released-after-b", 1, 2)
nra("next-released-after-c", 2, 1)
nra("next-released-after-missing", 9, 9)
nra("next-released-after-unaired", 1, 3, unaired=True)
anime_eps = [
    ep(videoId="tt1:1:1", seasonNumber=1, episodeNumber=1, releasedDate="2024-01-01"),
    ep(videoId="tt1:1:2", seasonNumber=1, episodeNumber=2, releasedDate="2024-01-02"),
    ep(videoId="tt1:2:1", seasonNumber=2, episodeNumber=1, releasedDate="2024-01-03"),
    ep(videoId="tt1:2:2", seasonNumber=2, episodeNumber=2, releasedDate="2024-01-04"),
]
nra("next-released-after-anime", 1, 3, eps=anime_eps)

dec_eps = [
    ep(videoId="tt1:1:1", seasonNumber=1, episodeNumber=1, releasedDate="2024-01-01", title="E1"),
    ep(videoId="tt1:1:2", seasonNumber=1, episodeNumber=2, releasedDate="2024-01-03", title="E2"),
    ep(videoId="tt1:1:3", seasonNumber=1, episodeNumber=3, releasedDate="2024-01-05", title="E3"),
    ep(videoId="tt1:1:4", seasonNumber=1, episodeNumber=4, releasedDate="2024-01-20", title="E4"),
]
def decide(case, progress=None, watched=None, **kw):
    inp = {"content": {"type": "series", "id": "tt1"}, "episodes": dec_eps,
           "progressRecords": progress or [], "watchedRecords": watched or [],
           "todayIsoDate": TODAY, "nowEpochMs": NOW}
    inp.update(kw)
    write("watching", case, inp)

decide("decide-action-play")
decide("decide-action-resume", progress=[prec(videoId="tt1:1:2", episodeNumber=2, lastUpdatedEpochMs=300, lastPositionMs=12345, identityKey="tt1_s1e2")])
decide("decide-action-upnext", watched=[wrec(episodeNumber=1, markedAtEpochMs=100)])
decide("decide-action-end", watched=[wrec(episodeNumber=3, markedAtEpochMs=100)])
decide("decide-action-watchagain", watched=[wrec(episodeNumber=3, markedAtEpochMs=100)], allowRewatch=True)
decide("decide-action-stale", progress=[prec(videoId="tt1:1:2", episodeNumber=2, lastUpdatedEpochMs=100, lastPositionMs=100, identityKey="tt1_s1e2")],
       watched=[wrec(episodeNumber=2, markedAtEpochMs=200)])
decide("decide-action-behind", progress=[prec(videoId="tt1:1:3", episodeNumber=3, lastUpdatedEpochMs=100, lastPositionMs=777, identityKey="tt1_s1e3")],
       watched=[wrec(episodeNumber=1, markedAtEpochMs=200)])
decide("decide-action-rewatch-keep", watched=[wrec(episodeNumber=1, markedAtEpochMs=10)],
       rewatchSeasonNumber=1, rewatchEpisodeNumber=1, rewatchMarkedAtEpochMs=50)
decide("decide-action-rewatch-advance", watched=[wrec(episodeNumber=2, markedAtEpochMs=100)],
       rewatchSeasonNumber=1, rewatchEpisodeNumber=1, rewatchMarkedAtEpochMs=50)
decide("decide-action-rewatch-reject", watched=[wrec(episodeNumber=3, markedAtEpochMs=100)],
       rewatchSeasonNumber=1, rewatchEpisodeNumber=1, rewatchMarkedAtEpochMs=50)
decide("decide-action-rewatch-resume", progress=[prec(videoId="tt1:1:2", episodeNumber=2, lastUpdatedEpochMs=60, lastPositionMs=777, identityKey="tt1_s1e2")],
       watched=[wrec(episodeNumber=1, markedAtEpochMs=10)],
       rewatchSeasonNumber=1, rewatchEpisodeNumber=1, rewatchMarkedAtEpochMs=50)
decide("decide-action-default-video", defaultVideoId="tt1:1:2")

def spr(case, resume, completed, furthest=True):
    inp = {"latestCompleted": completed, "preferFurthestEpisode": furthest}
    if resume is not None:
        inp["resumeRecord"] = resume
    write("watching", case, inp)

spr("should-prefer-resume-behind", prec(episodeNumber=3, lastUpdatedEpochMs=100),
    {"seasonNumber": 1, "episodeNumber": 1, "markedAtEpochMs": 200})
spr("should-prefer-resume-stale", prec(episodeNumber=2, lastUpdatedEpochMs=100),
    {"seasonNumber": 1, "episodeNumber": 2, "markedAtEpochMs": 200})
spr("should-prefer-resume-newer", prec(episodeNumber=2, lastUpdatedEpochMs=300),
    {"seasonNumber": 1, "episodeNumber": 2, "markedAtEpochMs": 200})
spr("should-prefer-resume-recency", prec(episodeNumber=3, lastUpdatedEpochMs=100),
    {"seasonNumber": 1, "episodeNumber": 1, "markedAtEpochMs": 200}, furthest=False)
spr("should-prefer-resume-none", None, {"seasonNumber": 1, "episodeNumber": 1, "markedAtEpochMs": 200})
spr("should-prefer-resume-nocompleted", prec(episodeNumber=2, lastUpdatedEpochMs=100), None)

write("watching", "watched-key", {"cases": [
    {"type": "movie", "id": "tt1"},
    {"type": " series ", "id": " abc ", "season": 2, "episode": 3},
    {"type": "movie", "id": "tt1", "season": 1},
    {"type": "movie", "id": "tt1", "episode": 5},
]})

write("watching", "playback-video-id", {"cases": [
    {"contentId": "tt1", "season": 1, "episode": 2},
    {"contentId": "tt1"},
    {"contentId": "tt1", "fallback": "fb1"},
    {"contentId": "tt1", "fallback": "  "},
    {"contentId": "tt1", "season": 1, "fallback": "fb"},
]})

# ---------------- progress ----------------
write("progress", "identity-keys", {"cases": [
    {"parentMetaId": "tt1", "season": 1, "episode": 2},
    {"parentMetaId": "tt1"},
    {"parentMetaId": "tt1", "season": 1, "episode": 2, "progressKey": "srv-key"},
    {"parentMetaId": "tt1", "season": 1, "episode": 2, "progressKey": "  "},
    {"parentMetaId": "tt1", "season": 1},
    {"parentMetaId": "tt1", "episode": 2},
]})

write("progress", "newest-by-key", {"entries": [
    entry(videoId="v-old", lastUpdatedEpochMs=100, lastPositionMs=1000),
    entry(videoId="v-new", lastUpdatedEpochMs=200, lastPositionMs=9000),
    entry(contentType="movie", parentMetaId="tt2", parentMetaType="movie", videoId="tt2vid",
          seasonNumber=None, episodeNumber=None, lastUpdatedEpochMs=50),
]})
write("progress", "newest-by-key-tie", {"entries": [
    entry(videoId="v1", title="Alpha", progressPercent=50.0, lastUpdatedEpochMs=100, lastPositionMs=1000),
    entry(videoId="v1", title="Beta", progressPercent=50.0, lastUpdatedEpochMs=100, lastPositionMs=1000),
    entry(videoId="v1", title="Alpha", progressPercent=60.0, lastUpdatedEpochMs=100, lastPositionMs=1000),
]})
write("progress", "newest-by-key-title", {"entries": [
    entry(videoId="v1", title="Alpha", lastUpdatedEpochMs=100, lastPositionMs=1000),
    entry(videoId="v1", title="Beta", lastUpdatedEpochMs=100, lastPositionMs=1000),
]})

def fresher_pair(a_kw, b_kw):
    return {"a": entry(**a_kw), "b": entry(**b_kw)}

write("progress", "fresher", {"cases": [
    fresher_pair({"lastUpdatedEpochMs": 200}, {"lastUpdatedEpochMs": 100}),
    fresher_pair({"lastUpdatedEpochMs": 100}, {"lastUpdatedEpochMs": 200}),
    fresher_pair({}, {}),
    fresher_pair({"progressPercent": 60.0}, {"progressPercent": 50.0}),
    fresher_pair({"seasonNumber": None, "episodeNumber": None}, {"seasonNumber": 1, "episodeNumber": 1}),
    fresher_pair({"isCompleted": True}, {"isCompleted": False}),
    fresher_pair({"videoId": "bbb"}, {"videoId": "aaa"}),
]})

write("progress", "resume-entry", {"metaId": "tt1", "entries": [
    entry(videoId="tt1:1:1", episodeNumber=1, isCompleted=True, lastUpdatedEpochMs=300, lastPositionMs=3600000),
    entry(videoId="tt1:1:2", episodeNumber=2, isCompleted=False, lastUpdatedEpochMs=200, lastPositionMs=5000),
]})
write("progress", "resume-entry-open", {"metaId": " tt1 ", "entries": [
    entry(videoId="tt1:1:1", parentMetaType="tv", episodeNumber=1, isCompleted=False, lastUpdatedEpochMs=100, lastPositionMs=5000),
    entry(videoId="tt1:1:2", parentMetaType="tv", episodeNumber=2, isCompleted=False, lastUpdatedEpochMs=200, lastPositionMs=6000),
]})
write("progress", "resume-entry-empty", {"metaId": "  ", "entries": [entry()]})

cw_entries = [
    entry(videoId="tt1:1:1", episodeNumber=1, lastPositionMs=5000, lastUpdatedEpochMs=100),
    entry(videoId="tt1:1:2", episodeNumber=2, isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=300),
    entry(videoId="tt1:1:3", episodeNumber=3, lastPositionMs=3000, lastUpdatedEpochMs=200),
    entry(contentType="movie", parentMetaId="tt2", parentMetaType="movie", videoId="tt2vid",
          seasonNumber=None, episodeNumber=None, lastPositionMs=2000, lastUpdatedEpochMs=400),
    entry(parentMetaId="tt3", videoId="tt3:1:1", lastPositionMs=100, progressPercent=95.0, lastUpdatedEpochMs=500),
    entry(parentMetaId="tt4", videoId="tt4:1:1", source="trakt_history", lastPositionMs=5000, lastUpdatedEpochMs=600),
    entry(parentMetaId="tt5", videoId="tt5:1:1", lastPositionMs=0, progressPercent=0.0, lastUpdatedEpochMs=700),
]
write("progress", "continue-watching", {"entries": cw_entries})
write("progress", "continue-watching-limit", {"entries": cw_entries, "limit": 1})

def snap_entry(**kw):
    base = entry(lastPositionMs=5000, lastUpdatedEpochMs=1000)
    base.update(kw); return base

write("progress", "snapshot-replace", {"cases": [
    {"existing": snap_entry(isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=1000),
     "candidate": snap_entry(lastUpdatedEpochMs=1500)},
    {"existing": snap_entry(isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=5000),
     "candidate": snap_entry(lastUpdatedEpochMs=1000)},
    {"existing": snap_entry(lastUpdatedEpochMs=1000),
     "candidate": snap_entry(isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=5000)},
    {"existing": snap_entry(lastUpdatedEpochMs=4500),
     "candidate": snap_entry(isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=5000)},
    {"existing": snap_entry(lastUpdatedEpochMs=1000), "candidate": snap_entry(lastUpdatedEpochMs=2000)},
    {"existing": snap_entry(lastUpdatedEpochMs=2000), "candidate": snap_entry(lastUpdatedEpochMs=1000)},
    {"existing": snap_entry(isCompleted=True, lastUpdatedEpochMs=1000),
     "candidate": snap_entry(isCompleted=True, lastUpdatedEpochMs=2000)},
    {"existing": snap_entry(lastUpdatedEpochMs=1000),
     "candidate": snap_entry(lastPositionMs=0, lastUpdatedEpochMs=9000)},
]})

write("progress", "normalize-completion", {"cases": [
    entry(lastPositionMs=3384000, durationMs=3600000),
    entry(lastPositionMs=100, durationMs=3600000, progressPercent=95.0),
    entry(lastPositionMs=100, durationMs=3600000, progressPercent=120.0),
    entry(lastPositionMs=5000, durationMs=0, isCompleted=True),
    entry(lastPositionMs=5000, durationMs=0, isCompleted=False),
    entry(lastPositionMs=-50, durationMs=3600000),
    entry(source="simkl_playback", lastPositionMs=100, durationMs=3600000, progressPercent=95.0),
    entry(lastPositionMs=3168000, durationMs=3600000, completionFraction=0.85),
]})

write("progress", "resume-position", {"cases": [
    {"entry": entry(lastPositionMs=5000, durationMs=3600000), "actualDurationMs": 7200000},
    {"entry": entry(lastPositionMs=5000, durationMs=3600000), "actualDurationMs": 3000},
    {"entry": entry(lastPositionMs=0, durationMs=0, progressPercent=50.0), "actualDurationMs": 3600000},
    {"entry": entry(lastPositionMs=0, durationMs=0), "actualDurationMs": 3600000},
    {"entry": entry(lastPositionMs=5000, durationMs=3600000), "actualDurationMs": 0},
    {"entry": entry(lastPositionMs=-100, durationMs=0), "actualDurationMs": 3600000},
    {"entry": entry(lastPositionMs=0, durationMs=3600000, progressPercent=25.0), "actualDurationMs": 3600000},
]})

write("progress", "resolve-for-video", {"videoId": "v1", "entries": [
    entry(videoId="v1", parentMetaId="tt1", lastUpdatedEpochMs=100),
    entry(videoId="v1", parentMetaId="tt2-movie", parentMetaType="movie", contentType="movie",
          seasonNumber=None, episodeNumber=None, lastUpdatedEpochMs=200),
    entry(videoId="v2", parentMetaId="tt1", lastUpdatedEpochMs=300),
]})
write("progress", "resolve-for-video-filtered", {"videoId": "v1", "parentMetaId": "tt2-movie", "entries": [
    entry(videoId="v1", parentMetaId="tt1", lastUpdatedEpochMs=100),
    entry(videoId="v1", parentMetaId="tt2-movie", parentMetaType="movie", contentType="movie",
          seasonNumber=None, episodeNumber=None, lastUpdatedEpochMs=200),
]})
write("progress", "resolve-for-video-one", {"videoId": "v1", "entries": [
    entry(videoId="v1", parentMetaId="tt1", lastUpdatedEpochMs=100),
    entry(videoId="v1", parentMetaId="tt1", lastUpdatedEpochMs=200, lastPositionMs=9000),
]})

write("progress", "identity-upsert", {"entries": [
    entry(videoId="old-vid", progressKey="srv-opaque-1", lastUpdatedEpochMs=100),
], "candidate": entry(videoId="new-vid", lastPositionMs=5000)})
write("progress", "identity-upsert-exact", {"entries": [
    entry(videoId="cand-vid", progressKey="k-exact", lastUpdatedEpochMs=100),
    entry(videoId="other-vid", progressKey="k-fresh", lastUpdatedEpochMs=999),
], "candidate": entry(videoId="cand-vid", lastPositionMs=5000)})

write("progress", "reconcile-keys", {
    "serverRecords": [
        {"contentId": "tt1", "contentType": "series", "videoId": "srv-vid-1", "season": 1, "episode": 1, "progressKey": "srv1"},
        {"contentId": "tt1", "contentType": "series", "videoId": "srv-vid-2", "season": 1, "episode": 2, "progressKey": "srv2"},
    ],
    "localEntries": [
        entry(videoId="local-vid-1", episodeNumber=1, progressKey=None),
        entry(videoId="local-vid-2", episodeNumber=2, progressKey="srv2"),
        entry(contentType="movie", parentMetaId="tt3", parentMetaType="movie", videoId="local-vid-3",
              seasonNumber=None, episodeNumber=None, progressKey="localkey"),
    ],
})

write("progress", "seed-guards", {"entries": [
    entry(parentMetaId="tt1", lastPositionMs=5000),
    entry(parentMetaId="tt1", isCompleted=True, lastPositionMs=3600000),
    entry(parentMetaId="tmdb:", isCompleted=True, lastPositionMs=3600000),
    entry(parentMetaId="tt4", lastPositionMs=0),
    entry(parentMetaId="tt5", source="trakt_history", lastPositionMs=5000),
    entry(parentMetaId="tt6", lastPositionMs=0, progressPercent=10.0),
], "malformedCases": [None, "", "tmdb", "TMDB:", "imdb", "trakt", "tt123", " tmdb "]})

decode_payload = {
    "entries": [
        entry(videoId="va", episodeNumber=1, lastUpdatedEpochMs=100, lastPositionMs=1000),
        entry(videoId="vb", episodeNumber=1, lastUpdatedEpochMs=200, lastPositionMs=2000),
        entry(videoId="vd", episodeNumber=1, lastUpdatedEpochMs=200, lastPositionMs=2000, progressPercent=60.0),
        entry(parentMetaId="tt2", videoId="vc", episodeNumber=1, lastUpdatedEpochMs=150, lastPositionMs=3384000),
    ],
    "lastSuccessfulPushEpochMs": 42, "deltaCursorEventId": 7, "deltaInitialized": True,
    "dirtyProgressKeys": ["tt1_s1e1", "ghost"],
}
write("progress", "decode-migration", {"payload": json.dumps(decode_payload, sort_keys=True, separators=(",", ":"))})

write("progress", "store-complete", {"cases": [
    {"positionMs": 3060000, "durationMs": 3600000, "isEnded": False, "completionFraction": 0.85},
    {"positionMs": 3024000, "durationMs": 3600000, "isEnded": False, "completionFraction": 0.85},
    {"positionMs": 59000, "durationMs": 60000, "isEnded": True, "completionFraction": None},
    {"positionMs": 1000, "durationMs": 3600000, "isEnded": False, "completionFraction": None},
    {"positionMs": 121000, "durationMs": 121000, "isEnded": True, "completionFraction": None},
]})

# ---------------- watched ----------------
write("watched", "aliases-keys", {"cases": [
    {"type": "movie", "id": "tt1"},
    {"type": "Film", "id": "tt1"},
    {"type": "anime", "id": "tt9", "season": 0, "episode": 1},
    {"type": "documentary", "id": "d1"},
    {"type": " Movie ", "id": " tt2 "},
    {"type": "TVShow", "id": "tt3"},
]})

import calendar
def epoch_ms(y, mo, d, h=0, mi=0, s=0):
    return calendar.timegm((y, mo, d, h, mi, s, 0, 0, 0)) * 1000

write("watched", "compact-timestamp", {"cases": [
    20240101120000,
    19991231235959,
    1704067200000,
    20241301120000,
    20240230000000,
    0,
    29991231235959,
    18991231235959,
]})
print("expected compact values:", [epoch_ms(2024,1,1,12), epoch_ms(1999,12,31,23,59,59), epoch_ms(2999,12,31,23,59,59)])

# ---------------- library ----------------
write("library", "item-key", {"cases": [
    {"id": "tt1", "type": "movie"},
    {"id": " tt1 ", "type": " Series "},
    {"id": "tt1", "type": "TV"},
]})

write("library", "status-changes", {
    "items": [
        libitem(id="tt-m1", type="movie", name="M1", status=None, statusUpdatedAt=0),
        libitem(id="tt-m2", type="movie", name="M2", status="WATCHING", statusUpdatedAt=100),
        libitem(id="tt-s1", type="series", name="S1", status=None, statusUpdatedAt=0),
        libitem(id="tt-s2", type="series", name="S2", status="COMPLETED", statusUpdatedAt=9999),
        libitem(id="tt-s3", type="series", name="S3", status="WATCHING", statusUpdatedAt=4000),
        libitem(id="tt-a1", type="anime", name="A1", status=None, statusUpdatedAt=0),
        libitem(id="tt-d1", type="documentary", name="D1", status=None, statusUpdatedAt=0),
        libitem(id="tt-s4", type="series", name="S4", status="PLAN_TO_WATCH", statusUpdatedAt=9000),
    ],
    "progress": [
        entry(contentType="movie", parentMetaId="tt-m1", parentMetaType="movie", videoId="tt-m1",
              seasonNumber=None, episodeNumber=None, isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=5000),
        entry(contentType="movie", parentMetaId="tt-m2", parentMetaType="movie", videoId="tt-m2",
              seasonNumber=None, episodeNumber=None, isCompleted=False, lastPositionMs=3000, lastUpdatedEpochMs=300),
        entry(parentMetaId="tt-a1", parentMetaType="anime", videoId="tt-a1:1:1", lastPositionMs=2000, lastUpdatedEpochMs=700),
    ],
    "watched": [
        witem(id="tt-s1", type="series", markedAtEpochMs=4000),
        witem(id="tt-s2", type="series", markedAtEpochMs=4000),
        witem(id="tt-s3", type="series", markedAtEpochMs=4000),
        witem(id="tt-s4", type="series", markedAtEpochMs=100),
    ],
    "fullyWatchedSeriesKeys": ["series:tt-s1:-1:-1", "series:tt-s3:-1:-1"],
})

write("library", "initial-status", {
    "item": libitem(id="tt-x", type="movie", name="X", status="COMPLETED", statusUpdatedAt=555, savedAtEpochMs=900),
    "progress": [entry(contentType="movie", parentMetaId="tt-x", parentMetaType="movie", videoId="tt-x",
                       seasonNumber=None, episodeNumber=None, isCompleted=True, lastPositionMs=3600000, lastUpdatedEpochMs=300)],
    "watched": [], "fullyWatchedSeriesKeys": [],
})
write("library", "initial-status-none", {
    "item": libitem(id="tt-x", type="movie", name="X", status="COMPLETED", statusUpdatedAt=555, savedAtEpochMs=900),
    "progress": [], "watched": [], "fullyWatchedSeriesKeys": [],
})

write("library", "snapshot-reconcile", {
    "serverItems": [
        libitem(id="tt1", type="series", name="Server One", status=None, statusUpdatedAt=0, savedAtEpochMs=10),
        libitem(id="tt2", type="movie", name="Server Two", status="WATCHING", statusUpdatedAt=500, savedAtEpochMs=20),
        libitem(id="tt9", type="series", name="Server Nine", status=None, statusUpdatedAt=0, savedAtEpochMs=30),
    ],
    "localItemsByKey": {
        "series:tt1": libitem(id="tt1", type="series", name="Local One", status="ON_HOLD", statusUpdatedAt=111, savedAtEpochMs=10),
        "movie:tt2": libitem(id="tt2", type="movie", name="Local Two", status="PLAN_TO_WATCH", statusUpdatedAt=100, savedAtEpochMs=20),
    },
    "pendingUpsertKeys": {"movie:tt2": {"content_id": "tt2", "content_type": "movie"}},
    "pendingDeleteKeys": {"series:tt9": {"content_id": "tt9", "content_type": "series"}},
})

write("library", "delta-reconcile", {
    "events": [
        {"eventId": 3, "operation": "upsert", "item": libitem(id="tt1", type="series", name="Delta One", status="COMPLETED", statusUpdatedAt=900, savedAtEpochMs=10)},
        {"eventId": 1, "operation": "upsert", "item": libitem(id="tt2", type="movie", name="Delta Two", status="COMPLETED", statusUpdatedAt=800, savedAtEpochMs=20)},
        {"eventId": 2, "operation": "delete", "item": libitem(id="tt3", type="series", name="Delta Three", status=None, statusUpdatedAt=0, savedAtEpochMs=30)},
        {"eventId": 4, "operation": " UPSERT ", "item": libitem(id="tt2", type="movie", name="Delta Two B", status="DROPPED", statusUpdatedAt=50, savedAtEpochMs=20)},
    ],
    "currentItemsByKey": {
        "series:tt1": libitem(id="tt1", type="series", name="Current One", status=None, statusUpdatedAt=0, savedAtEpochMs=10),
        "movie:tt2": libitem(id="tt2", type="movie", name="Current Two", status="WATCHING", statusUpdatedAt=100, savedAtEpochMs=20),
        "series:tt3": libitem(id="tt3", type="series", name="Current Three", status="WATCHING", statusUpdatedAt=100, savedAtEpochMs=30),
    },
    "pendingUpsertKeys": {"movie:tt2": {"content_id": "tt2", "content_type": "movie"}},
    "pendingDeleteKeys": {"series:tt3": {"content_id": "tt3", "content_type": "series"}},
    "cursorEventId": 10,
})
write("library", "delta-reconcile-nochange", {
    "events": [],
    "currentItemsByKey": {
        "series:tt1": libitem(id="tt1", type="series", name="Current One", status=None, statusUpdatedAt=0, savedAtEpochMs=10),
    },
    "pendingUpsertKeys": {}, "pendingDeleteKeys": {}, "cursorEventId": 5,
})

write("library", "sort-options", {"sourceMode": "LOCAL"})
write("library", "sort-options-trakt", {"sourceMode": "TRAKT"})
write("library", "sort-options-mdblist", {"sourceMode": "MDBLIST"})

sort_items_base = [
    libitem(id="tt2", type="series", name="The Beta", savedAtEpochMs=300, releaseInfo="2020-01-01"),
    libitem(id="tt1", type="series", name="Alpha", savedAtEpochMs=100, releaseInfo="2024-05-01"),
    libitem(id="tt3", type="movie", name="", savedAtEpochMs=200, releaseInfo=None),
    libitem(id="tt4", type="movie", name="An American Tale", savedAtEpochMs=400, releaseInfo="1999"),
]
def sort_case(case, selected, mode, list_key=None, provider_order=None, items=None):
    inp = {"items": items or sort_items_base, "selected": selected, "sourceMode": mode}
    if list_key is not None: inp["listKey"] = list_key
    if provider_order is not None: inp["providerOrder"] = provider_order
    write("library", case, inp)

sort_case("sort-items-title", "TITLE_ASC", "LOCAL")
sort_case("sort-items-added", "ADDED_DESC", "LOCAL")
rank_items = [
    libitem(id="tt2", type="series", name="The Beta", savedAtEpochMs=300, traktRank=2),
    libitem(id="tt1", type="series", name="Alpha", savedAtEpochMs=100, traktRank=9, listRanks={"series": 1}),
    libitem(id="tt3", type="movie", name="", savedAtEpochMs=200),
    libitem(id="tt4", type="movie", name="An American Tale", savedAtEpochMs=400, traktRank=2),
]
sort_case("sort-items-default", "DEFAULT", "TRAKT", list_key="series", items=rank_items)
sort_case("sort-items-released", "RELEASED_ASC", "MDBLIST")
sort_case("sort-items-provider", "ADDED_DESC", "LOCAL", provider_order={"series:tt1": 0, "series:tt2": 5})

write("library", "display-codec", {"cases": [
    {"layoutMode": "HORIZONTAL", "sortOption": "DEFAULT", "selectedSectionKey": None, "selectedType": None},
    {"layoutMode": "VERTICAL", "sortOption": "TITLE_ASC", "selectedSectionKey": "series", "selectedType": "movie"},
]})

proj_sections = [
    {"type": "series", "displayTitle": "Series", "items": [
        libitem(id="tt1", type="series", name="Beta Show", genres=["Drama", "Sci-Fi"], releaseInfo="2021"),
        libitem(id="tt2", type="series", name="Alpha Show", genres=["Drama"], releaseInfo="2023"),
    ]},
    {"type": "movie", "displayTitle": "Movies", "items": [
        libitem(id="tt3", type="movie", name="Gamma Movie", mediaCategory="anime", genres=["Action"], releaseInfo="2022"),
        libitem(id="tt4", type="movie", name="Delta Movie", genres=[], releaseInfo=None),
    ]},
]
write("library", "vertical-projection", {
    "sections": proj_sections, "sourceMode": "LOCAL", "selectedSectionKey": None,
    "selectedType": None, "sortOption": "TITLE_ASC", "providerOrders": {},
    "selectedGenre": None, "selectedYear": None, "watchedFilter": "ALL", "watchedIds": [],
})
write("library", "vertical-projection-filtered", {
    "sections": proj_sections, "sourceMode": "LOCAL", "selectedSectionKey": None,
    "selectedType": "Series", "sortOption": "TITLE_ASC", "providerOrders": {},
    "selectedGenre": "drama", "selectedYear": "2021", "watchedFilter": "WATCHED", "watchedIds": ["tt1"],
})

print("fixtures written:", sorted(str(p.relative_to(ROOT)) for p in ROOT.rglob("*.json")))

# ---------------- watched (step 2: payload codec + compaction) ----------------
write("watched", "provider-compaction", {"items": [
    {"id": "tt1", "type": "series", "name": "Show One", "season": 1, "episode": 2, "markedAtEpochMs": 200},
    {"id": "tt1", "type": "series", "name": "Show One", "season": 1, "episode": 1, "markedAtEpochMs": 100},
    {"id": "tt1", "type": "series", "name": "Show One", "markedAtEpochMs": 50},
    {"id": "tt1", "type": "series", "name": "Show One", "season": 2, "episode": 1, "videoId": "tt1:2:1", "markedAtEpochMs": 300},
    {"id": "tt1", "type": "series", "name": "Show One", "season": 1, "episode": 1, "videoId": "tt1:1:1b", "markedAtEpochMs": 120},
    {"id": "tt1", "type": "series", "name": "Show One (alt)", "season": 1, "episode": 1, "markedAtEpochMs": 150},
    {"id": "tt2", "type": "movie", "name": "Movie Two", "poster": "p.jpg", "markedAtEpochMs": 400},
    {"id": "tt3", "type": "movie", "name": "Tracked", "releaseInfo": "2024", "trackingProviderId": "trakt", "trackingProviderItemId": "42", "trackingSourceUrl": "https://example.invalid/x", "markedAtEpochMs": 500},
]})
write("watched", "extra-key-compaction", {"keys": [
    "series:tt1:1:1", "series:tt1:1:2", "series:tt1:2:1", "series:tt1:-1:-1",
    "movie:tt2:-1:-1", "tv:tt1:1:1", "series:tmdb:123:1:2",
    "series:tt1:1:1",
    "notakey", "a:b", "movie::1:2", "movie:tt9:x:2", ":tt1:1:2",
]})
