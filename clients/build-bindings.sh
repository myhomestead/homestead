#!/usr/bin/env bash
# Builds the library and generates its Kotlin and Swift bindings:
#   kotlin/src/main/kotlin/uniffi/homestead_client/homestead_client.kt
#   swift/Sources/HomesteadClient/homestead_client.swift (+ the FFI header)
# For phones, build the library for their targets too (see docs/native-library.md).
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build -p homestead-client --lib ${RELEASE:+--release}
dir=target/${RELEASE:+release}${RELEASE:-debug}
case "$(uname)" in Darwin) lib="$dir/libhomestead_client.dylib" ;; *) lib="$dir/libhomestead_client.so" ;; esac
gen() { cargo run -q -p homestead-client --features bindgen --bin uniffi-bindgen -- generate --library "$lib" --no-format "$@"; }
gen --language kotlin --out-dir clients/kotlin/src/main/kotlin
gen --language swift --out-dir clients/swift/Sources/HomesteadClient
mkdir -p clients/swift/Sources/homestead_clientFFI/include
mv clients/swift/Sources/HomesteadClient/homestead_clientFFI.h clients/swift/Sources/homestead_clientFFI/include/
mv clients/swift/Sources/HomesteadClient/homestead_clientFFI.modulemap clients/swift/Sources/homestead_clientFFI/include/module.modulemap
echo "Bindings are in clients/kotlin and clients/swift; the library is $lib"
