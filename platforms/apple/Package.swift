// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Mauimaui_webview",
    platforms: [.iOS(.v15), .macOS(.v12)],
    products: [.library(name: "Mauimaui_webview", type: .static, targets: ["Mauimaui_webview"])],
    targets: [.target(name: "Mauimaui_webview", path: "Sources")]
)
