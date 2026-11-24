// swift-tools-version: 5.10
import PackageDescription

let package = Package(
    name: "Homestead",
    platforms: [
        .macOS(.v14),
    ],
    products: [
        .executable(name: "Homestead", targets: ["Homestead"]),
    ],
    targets: [
        .executableTarget(
            name: "Homestead",
            path: "Sources/Homestead"
        ),
    ]
)
