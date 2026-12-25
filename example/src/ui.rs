use ::maui_webview::{Controller, Options, WebView};
use maui::{FontWeight, Window, div, prelude::*, px, rgb};

#[derive(Default)]
pub struct AppView {
    controller: Option<Controller>,
    status: String,
}
const HTML: &str = include_str!("start.html");
impl AppView {
    fn action(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(controller) = self.controller.clone() else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let result = match i {
                0 => controller
                    .html(HTML, None)
                    .await
                    .map(|_| "Local page".to_string()),
                1 => controller.back().await.map(|_| "Back".into()),
                2 => controller.forward().await.map(|_| "Forward".into()),
                3 => controller.reload().await.map(|_| "Reload".into()),
                4 => controller
                    .evaluate("document.title")
                    .await
                    .map(|value| value.to_string()),
                _ => controller
                    .load("https://maui.rs")
                    .await
                    .map(|_| "maui.rs".into()),
            };
            let _ = this.update(cx, |view, cx| {
                view.status = result.unwrap_or_else(|e| e.to_string());
                cx.notify()
            });
        })
        .detach()
    }
}
impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.controller.is_none() && self.status.is_empty() {
            match cx
                .service::<WebView>()
                .ok_or_else(|| "WebView unavailable".to_owned())
                .and_then(|api| {
                    api.create(Options::default(), window, cx)
                        .map_err(|e| e.to_string())
                }) {
                Ok(controller) => {
                    self.controller = Some(controller);
                    self.action(0, cx)
                }
                Err(e) => self.status = e,
            }
        }
        let safe = window.safe_area_padding();
        let mut bar = div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .p(px(14.))
            .items_center();
        for (i, title) in ["Home", "Back", "Forward", "Reload", "Get title", "maui.rs"]
            .into_iter()
            .enumerate()
        {
            bar = bar.child(
                div()
                    .id(("command", i))
                    .px(px(12.))
                    .py(px(9.))
                    .bg(rgb(if i == 0 { 0x295bd4 } else { 0xffffff }))
                    .rounded(px(10.))
                    .text_color(rgb(if i == 0 { 0xffffff } else { 0x204aa5 }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title)
                    .cursor_pointer()
                    .on_click(cx.listener(move |view, _, _, cx| view.action(i, cx))),
            );
        }
        let mut area = div().flex_1().min_h(px(0.)).bg(rgb(0xffffff));
        if let Some(controller) = &self.controller {
            area = area.child(controller.element());
        }
        div()
            .size_full()
            .pt(safe.top)
            .pb(safe.bottom)
            .pl(safe.left)
            .pr(safe.right)
            .flex()
            .flex_col()
            .bg(rgb(0xf0f4fc))
            .text_color(rgb(0x293c65))
            .text_size(px(14.))
            .child(bar)
            .child(area)
            .child(div().px(px(18.)).py(px(10.)).child(self.status.clone()))
    }
}
