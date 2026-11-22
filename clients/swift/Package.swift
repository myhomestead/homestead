// swift-tools-version:5.9
// HomesteadClient for iOS and macOS apps. Run ../build-bindings.sh first for
// the Swift sources and FFI header, and build HomesteadClientFFI.xcframework
// (see docs/native-library.md).
import PackageDescription

let package = Package(
    name: "HomesteadClient",
    platforms: [.iOS(.v15), .macOS(.v12)],
    products: [
        .library(name: "HomesteadClient", targets: ["HomesteadClient"]),
    ],
    targets: [
        .binaryTarget(name: "homestead_clientFFI", path: "HomesteadClientFFI.xcframework"),
        .target(name: "HomesteadClient", dependencies: ["homestead_clientFFI"]),
        .testTarget(name: "HomesteadClientTests", dependencies: ["HomesteadClient"]),
    ]
)
