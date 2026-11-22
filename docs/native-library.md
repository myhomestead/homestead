# The native library: homestead-client

`clients/homestead-client` is a Rust library that does the hard parts for a
phone, desktop or web app that works with a Homestead. It's used from
Swift and Kotlin through generated bindings (UniFFI), or from Rust directly.
`docs/native-apps.md` describes what the family sees.

| It handles | So the app doesn't |
| --- | --- |
| Turning a typed or scanned address into one form | Parse URLs |
| Sign-in: discovery, PKCE, state and issuer checks, registering while in development | Write OAuth |
| Keeping the sign-in fresh, one renewal at a time, in the platform's secure storage | Handle expiry or token reuse |
| Where the app stands: connected, waiting for an admin, declined, can't reach it, signed out | Interpret 401s and 403s |
| A local SQLite copy of the collections it asked for, kept current from the change feed | Write sync |
| Changes made offline, sent in order later; someone else's newer version is merged with the app's fields on top | Queue or resolve conflicts |
| Watching in the background, with the Homestead holding requests open instead of polling | Write a poller |

Calls block on the network: call them off the main thread.

## Swift

```swift
import HomesteadClient

let homestead = try Homestead(
    config: AppConfig(
        clientId: "https://chorely.app/homestead.json",   // "" while developing
        clientName: "Chorely",
        redirectUri: "https://chorely.app/homestead/callback",
        scopes: ["tasks:write"],
        dataDir: appSupport.path),
    secrets: KeychainStore())          // your SecureStore, backed by the Keychain

// Connecting: open the sign-in page in ASWebAuthenticationSession.
let url = try homestead.startSignIn(address: typedOrScanned)
let callback = try await webAuthSession(url)            // the redirect it lands on
switch try homestead.finishSignIn(callbackUrl: callback.absoluteString) {
case .connected: showTasks()
case .waitingForAdmin: showWaiting()   // starts working by itself once allowed
default: break
}

// Using it: read the local copy, change it, and let the watcher sync.
let tasks = try homestead.records(collection: "tasks")
_ = try homestead.update(collection: "tasks", id: task.id, patch: #"{"done": true}"#)
let watcher = homestead.watch(listener: self)  // ChangeListener: onSync, onStatus
```

## Kotlin (Android)

```kotlin
val homestead = Homestead(
    AppConfig("https://chorely.app/homestead.json", "Chorely",
              "https://chorely.app/homestead/callback", listOf("tasks:write"), filesDir.path),
    KeystoreStore(context))   // your SecureStore, e.g. EncryptedSharedPreferences

// Off the main thread (Dispatchers.IO):
val url = homestead.startSignIn(address)
CustomTabsIntent.Builder().build().launchUrl(context, Uri.parse(url))
// In the activity that receives the App Link:
val status = homestead.finishSignIn(intent.data.toString())

val tasks = homestead.records("tasks")
homestead.create("tasks", """{"title": "Feed the cat"}""")
val watcher = homestead.watch(listener)
```

## API

| Call | Does |
| --- | --- |
| `homesteadAddress(input)` | `ellis.example.com`, a scanned code or a pasted link → `https://ellis.example.com` |
| `Homestead(config, secrets)` | Opens the local copy; no network |
| `startSignIn(address)` → URL | Checks it's a Homestead, registers if `clientId` is empty, starts PKCE |
| `finishSignIn(callbackUrl)` → `Status` | Checks `state` and `iss`, trades the code, saves the tokens |
| `status()` → `Status` | `Connected(homestead, person, scopes)`, `WaitingForAdmin`, `Declined`, `Unreachable`, `SignedOut` |
| `sync()` → `SyncReport` | Sends queued changes, then updates the copy (`changed`, `sent`, `merged`, `refused`) |
| `watch(listener)` → `Watcher` | Syncs on a background thread until `stop()`; tells the listener about syncs and status changes |
| `records(collection)`, `record(collection, id)` | The local copy, as `Record(collection, id, path, etag, json)` |
| `create(collection, json)`, `update(collection, id, patch)`, `delete(collection, id)` | Change the copy now; sent at once if possible, otherwise at the next sync |
| `pendingChanges()` | Changes not sent yet |
| `call(method, path, body)` | Any other API call, as JSON |
| `signOut()` | Ends the connection on the Homestead, forgets tokens, clears the copy |

Errors: `Unreachable`, `SignedOut`, `WaitingForAdmin`, `Refused(status, detail)`,
`Invalid`. Their text is written for people.

How changes are resolved:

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

- **Rust:** `clients/homestead-client/tests/flow.rs` runs a whole phone
  life against a real Homestead: waiting for an admin, offline changes,
  syncing both ways, merging, refusal, token renewal, watching, an
  unreachable Homestead, and signing out.
- **Kotlin:** the bindings were run on the JVM against a real Homestead,
  with a Kotlin `SecureStore` and `ChangeListener`:
  - `clients/kotlin` runs it under Gradle;
  - `clients/kotlin/run-check.sh` runs it without Gradle or Maven.
- **Swift:** the bindings and a small test are generated, but haven't been
  compiled yet. That needs a Mac with Xcode.
