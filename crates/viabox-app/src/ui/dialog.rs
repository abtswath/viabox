use super::*;

pub fn confirm_action(
    title: &'static str,
    message: impl Into<String>,
    window: &mut Window,
    cx: &mut App,
    confirm: impl Fn(&mut App) -> Result<(), String> + 'static,
) {
    let message = message.into();
    let confirm = Rc::new(confirm);
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let confirm = confirm.clone();
        dialog
            .confirm()
            .title(title)
            .description(message.clone())
            .cancel_text(tr("common.cancel"))
            .ok_text(tr("ui.confirm"))
            .ok_variant(ButtonVariant::Danger)
            .on_ok(move |_, window, cx| {
                let result = confirm(cx);
                let close = result.is_ok();
                if let Err(error) = result {
                    NOTIFICATIONS.notify(Validation {
                        cx,
                        window: window.window_handle(),
                        text: error,
                    });
                }
                close
            })
    });
}
