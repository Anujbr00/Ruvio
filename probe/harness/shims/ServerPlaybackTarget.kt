package com.nuvio.app.features.servers

// PROBE SHIM (not app code): placeholder type for StreamItem.serverTarget.
// StreamParser never constructs a ServerPlaybackTarget (the field always
// stays null; the harness errors out if that ever changes), so this type's
// shape cannot affect any parsed value.
class ServerPlaybackTarget
