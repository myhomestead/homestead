# The native library: homestead-client

`clients/homestead-client` is a Rust library that does the hard parts for a
phone, desktop or web app that works with a Homestead. It's used from
Swift and Kotlin through generated bindings (UniFFI), or from Rust directly.
`docs/native-apps.md` describes what the family sees.

| It handles | So the app doesn't |
| --- | --- |
| Turning a typed or scanned address into one form (preserving `http://` for Home Wi-Fi `.local` and loopback) | Parse URLs |
| Sign-in: discovery, PKCE, state/issuer checks, and zero-website dynamic registration with your declared `collections` | Write OAuth or host a website |
| Schema evolution: automatic `syncSchema()` when an app update changes `collectionsJson`, plus `X-Homestead-Schema-Version` headers | Write schema migrations |
| Keeping the sign-in fresh, one renewal at a time, in the platform's secure storage | Handle expiry or token reuse |
| Where the app stands: connected, waiting for an admin, declined, can't reach it, signed out | Interpret 401s and 403s |
| A local SQLite copy of the collections it asked for, kept current from the change feed (automatically translated through bindings) | Write sync |
| Changes made offline, sent in order later; newer remote versions merge with the app's fields on top | Queue or resolve conflicts |
| Blobs (`uploadBlob`, `uploadBlobFile`, `downloadBlob`, `downloadBlobVariant`, `downloadBlobToFile`, `deleteBlob`), managed media cache with LRU + revoke/downgrade wipe (`cachedBlob`, `fetchCachedBlob`, `pruneMediaCache`), durable offline upload queue (`queueBlobUpload`, `flushUploads`), app state (`getState`, `updateState`), and server handlers (`runHandler`) | Hand-craft multipart/HTTP calls, media caches, or retry queues |
| Watching in the background, with the Homestead holding requests open instead of polling | Write a poller |

Calls block on the network: call them off the main thread.

## Swift

```swift
import HomesteadClient

let collectionsJson = """
[
  {
    "name": "chores",
    "type_name": "chore",
    "id_prefix": "ch",
    "fields": [
      { "name": "title", "kind": "string", "required": true },
      { "name": "done", "kind": "bool" }
    ]
  }
]
"""

let homestead = try Homestead(
    config: AppConfig(
        clientId: "",                                     // "" needs zero web hosting!
        clientName: "Chorely",
        redirectUri: "app.chorely:/oauth",
        scopes: ["chores:write", "blobs:write"],
        dataDir: appSupport.path,
        schemaVersion: 1,
        collectionsJson: collectionsJson),
    secrets: KeychainStore())                             // your SecureStore, backed by Keychain

// Connecting: open the sign-in page in ASWebAuthenticationSession.
let url = try homestead.startSignIn(address: typedOrScanned)
let callback = try await webAuthSession(url)              // the redirect it lands on
switch try homestead.finishSignIn(callbackUrl: callback.absoluteString) {
case .connected: showChores()
case .waitingForAdmin: showWaiting()                      // starts working once allowed
default: break
}

// Using it: read the local copy, change it, upload files, and let the watcher sync.
let chores = try homestead.records(collection: "chores")
_ = try homestead.update(collection: "chores", id: chore.id, patch: #"{"done": true}"#)
let blob = try homestead.uploadBlob(data: photoData, contentType: "image/jpeg")
let watcher = homestead.watch(listener: self)             // ChangeListener: onSync, onStatus
```

## Kotlin (Android)

```kotlin
val collectionsJson = """
[
  {
    "name": "chores",
    "type_name": "chore",
    "id_prefix": "ch",
    "fields": [
      { "name": "title", "kind": "string", "required": true },
      { "name": "done", "kind": "bool" }
    ]
  }
]
""".trimIndent()

val homestead = Homestead(
    AppConfig(
        clientId = "",                                    // no website required
        clientName = "Chorely",
        redirectUri = "app.chorely:/oauth",
        scopes = listOf("chores:write", "blobs:write"),
        dataDir = filesDir.path,
        schemaVersion = 1u,
        collectionsJson = collectionsJson,
    ),
    KeystoreStore(context),                               // your SecureStore
)

// Off the main thread (Dispatchers.IO):
val url = homestead.startSignIn(address)
CustomTabsIntent.Builder().build().launchUrl(context, Uri.parse(url))
// In the activity that receives the callback URI:
val status = homestead.finishSignIn(intent.data.toString())

val chores = homestead.records("chores")
homestead.create("chores", """{"title": "Feed the cat", "done": false}""")
val stateJson = homestead.getState()
val watcher = homestead.watch(listener)
```

## API

| Call | Does |
| --- | --- |
| `homesteadAddress(input)` | Normalizes addresses: `ellis.example.com` → `https://ellis.example.com`; Home Wi-Fi `.local` (e.g. `ellis.local:8787`), `localhost`, and `127.0.0.1` preserve `http://` |
| `parseInviteLink(inviteUrl)` → `ParsedInviteLink` | Parses direct invites (`/i/{id}#{secret}`), per-app Universal Links / App Links (`/apps/{app}/i/{id}#{secret}`), and custom-scheme browser handoff URLs (`<scheme>:/invite?url=...`) |
| `Homestead(config, secrets)` | Opens the local SQLite cache; no network. Optional `nativeLinksJson` configures iOS Universal Links (`/.well-known/apple-app-site-association`), Android App Links (`/.well-known/assetlinks.json`), custom-scheme handoff, and store download URLs on `/i/{id}` |
| `startSignIn(address)` → URL | Discovers the Homestead, registers with `schemaVersion` + `collectionsJson` + `nativeLinksJson` when `clientId` is empty (automatically reusing the household's approved app across family members' devices), starts PKCE |
| `finishSignIn(callbackUrl)` → `Status` | Verifies `state` and `iss`, exchanges the code, saves tokens |
| `claimAppInvite(inviteUrl, deviceName)` → `Status` | Claims an app-scoped invite URL (direct, per-app Universal Link, or `<scheme>:/invite?url=...` handoff) without browser sign-in and automatically enrolls an on-device mTLS certificate when supported |
| `status()` → `Status` | `Connected(homestead, person, scopes)`, `WaitingForAdmin`, `Declined`, `Unreachable`, `SignedOut` |
| `syncSchema()` → `SchemaSyncResult` | Sends `POST /v1/apps/{id}:syncSchema`; returns `status` (`"unchanged"`, `"applied"`, `"pending_approval"`), optional `proposal`, and `schemaVersion`. Also triggered automatically on `sync()` when `collectionsJson` changes |
| `sync()` → `SyncReport` | Syncs schema if changed, pushes queued offline changes, pulls `/v1/changes` (`changed`, `sent`, `merged`, `refused`) |
| `watch(listener)` → `Watcher` | Syncs on a background thread until `stop()`; notifies the listener on syncs and status changes |
| `records(collection)`, `record(collection, id)` | Local copy, as `Record(collection, id, path, etag, json)` |
| `create(collection, json)`, `update(collection, id, patch)`, `delete(collection, id)` | Updates the local copy immediately; sends right away when online, otherwise queued for next sync |
| `pendingChanges()` | Count of offline record mutations and active queued media uploads not yet pushed |
| `uploadBlob(data, contentType)` → `BlobInfo` | Uploads raw bytes to `POST /v1/blobs` (with automatic 401 refresh retry) |
| `uploadBlobFile(filePath, contentType, progress)` → `BlobInfo` | Streams a file from disk to `POST /v1/blobs` with progress callbacks |
| `downloadBlob(path)` → `Bytes` | Downloads raw bytes from `GET /v1/blobs/{id}:download` |
| `downloadBlobVariant(path, variant, format)` → `Bytes` | Downloads a derived variant (`thumb`, `view`, `poster`, `original`) in an optional format (`jpeg`, `webp`, `png`) |
| `downloadBlobToFile(path, destPath, variant, format, progress)` → `DownloadedBlob` | Streams a blob or variant directly to disk with progress callbacks |
| `cachedBlob(path, variant, format)` → `CachedBlob?` | Offline-only lookup in `data_dir/media/` (also resolves `"pending://{upload_id}"` staged uploads) |
| `fetchCachedBlob(path, variant, format, revalidate, progress)` → `CachedBlob` | Cache-first fetch into `data_dir/media/` with LRU eviction; `revalidate = true` sends `If-None-Match` (`304`) and purges on `403`/`404` |
| `evictCachedBlob(path)`, `clearMediaCache()`, `mediaCacheStats()`, `setMediaCacheMaxBytes(maxBytes)`, `pruneMediaCache()` | Manage LRU budget and manually evict or prune cached media (also pruned automatically on `sync()`, `refreshPermissions()`, `delete()`, and `signOut()`) |
| `queueBlobUpload(filePath, contentType, recordCollection, recordField, recordJson)` → `QueuedUpload` | Stages a durable local copy under `data_dir/uploads/` and writes an optimistic local record (`recordField = "pending://{upload_id}"`) |
| `queuedUploads()`, `flushUploads(progress)`, `retryUpload(uploadId)`, `cancelUpload(uploadId)` | Inspect, stream-flush (resuming atomically if the blob already uploaded), retry failed items, or cancel queued offline uploads |
| `deleteBlob(path)` | Deletes a blob via `DELETE /v1/blobs/{id}` and evicts its local cache entries |
| `getState()`, `updateState(patchJson)` | Reads and merge-patches the app's JSON state (`GET/PATCH /v1/apps/{id}/state`) |
| `runHandler(handler, inputJson)` | Runs a `from_pages` handler via `POST /v1/apps/{id}:runHandler` |
| `call(method, path, body)` | Any other `/v1/...` API call (automatically attaches `X-Homestead-Schema-Version` when `schemaVersion > 0`) |
| `signOut()` | Ends the connection on the Homestead, forgets tokens, clears the local copy |

Errors: `Unreachable`, `SignedOut`, `WaitingForAdmin`, `Refused(status, detail)`,
`Invalid`. Their text is written for people.

How offline conflicts are resolved:

- A change the Homestead refuses (say, a field of the wrong type) is
  dropped, the record goes back to the Homestead's version, and the reason
  is in `refused`.
- If the record changed there since the app last saw it, the app's patch is
  applied on top of the newer version (`merged`): the fields the app
  changed win, others are kept.
- While the app is waiting for an admin, changes stay queued.

## Building

```sh
clients/build-bindings.sh        # builds the library; writes clients/kotlin and clients/swift sources
```

- **iOS:** build `aarch64-apple-ios`, `aarch64-apple-ios-sim` and the macOS
  targets with `cargo build --release --target …`, combine the static
  libraries into `HomesteadClientFFI.xcframework` with
  `xcodebuild -create-xcframework`, and put it in `clients/swift`. The
  package there wraps it.
- **Android:** build with `cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 build --release`,
  put the `.so` files in `jniLibs`, and add the Kotlin sources and JNA
  (`net.java.dev.jna:jna:5.14.0@aar`).

## Tested

- **Rust:** `clients/homestead-client/tests/flow.rs` runs a full phone life
  against a real Homestead: zero-website schema registration, waiting for an
  admin, overlap binding, additive & breaking `sync_schema()`, blobs, app
  state, `run_handler`, offline changes, syncing both ways, merging, refusal,
  token renewal, watching, `.local` HTTP addressing, an unreachable Homestead,
  and signing out.
- **Kotlin:** the bindings run on the JVM against a real Homestead, with a
  Kotlin `SecureStore` and `ChangeListener` (`clients/kotlin`,
  `clients/kotlin/run-check.sh`).
- **Swift:** bindings and tests are generated via `clients/build-bindings.sh`
  (compiled on macOS with Xcode).
