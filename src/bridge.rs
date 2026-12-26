maui_plugin::native_bridge!(maui_maui_webview_invoke, crate::desktop::invoke);

impl Bridge {
    pub(super) fn release_session(
        &self,
        id: u32,
        app: maui::AsyncApp,
        #[cfg(target_os = "macos")] view: std::rc::Rc<std::cell::OnceCell<maui::NativeView>>,
    ) -> Result<maui_plugin::host::Release, maui_plugin::host::Error> {
        self.0.release_on_drop(
            "invoke",
            vec![serde_json::json!({"op":"close","id":id})],
            move |release| {
                #[cfg(target_os = "macos")]
                drop(view);
                app.spawn(async move |_| {
                    let _ = release.await;
                })
                .detach();
            },
        )
    }
}
