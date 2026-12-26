fn main() {
    maui_plugin::swiftpm::build(
        "Mauimaui_webview",
        &[
            ("macos", "platforms/apple"),
            ("ios", "platforms/apple"),
            ("tvos", "platforms/apple"),
            ("watchos", "platforms/apple"),
        ],
    );
}
