// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "Homestead",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .library(name: "HomesteadUI", targets: ["HomesteadUI"]),
        .executable(name: "Homestead", targets: ["Homestead"]),
    ],
    targets: [
        .target(
            name: "HomesteadUI",
            path: "Sources/HomesteadUI"
        ),
        .executableTarget(
            name: "Homestead",
            dependencies: ["HomesteadUI"],
            path: "Sources/Homestead"
        ),
        .testTarget(
            name: "HomesteadTests",
            dependencies: ["HomesteadUI"],
            path: "Tests/HomesteadTests"
        ),
    ]
)
