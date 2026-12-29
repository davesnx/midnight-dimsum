// swift-tools-version: 5.9
import PackageDescription

let package = Package(
  name: "MidnightDimsum",
  platforms: [.iOS(.v15), .macOS(.v12)],
  products: [.library(name: "MidnightDimsum", targets: ["MidnightDimsum"])],
  targets: [
    .binaryTarget(name: "CMidnightDimsum", path: "CMidnightDimsum.xcframework"),
    .target(name: "MidnightDimsum", dependencies: ["CMidnightDimsum"]),
    .testTarget(name: "MidnightDimsumTests", dependencies: ["MidnightDimsum"]),
  ]
)
