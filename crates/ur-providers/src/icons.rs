//! Offline monochrome provider marks shared by the desktop and web console.

use std::{collections::BTreeMap, sync::LazyLock};

use serde::Deserialize;

use crate::ProviderSpec;

pub const PROVIDER_ICON_PACK: &str = include_str!("../data/provider_icons.json");

#[derive(Deserialize)]
struct Icon {
    view: f32,
    body: String,
}

static ICONS: LazyLock<BTreeMap<String, Icon>> = LazyLock::new(|| {
    serde_json::from_str(PROVIDER_ICON_PACK).expect("embedded provider icon pack is valid JSON")
});

pub fn provider_icon_key(spec: &ProviderSpec) -> Option<&str> {
    [spec.id.as_str(), spec.icon_slug.as_str()]
        .into_iter()
        .find(|key| ICONS.contains_key(*key))
}

pub fn provider_icon_sprite() -> &'static str {
    use std::fmt::Write as _;

    static SPRITE: LazyLock<String> = LazyLock::new(|| {
        let mut svg = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg">"#);
        for (id, icon) in ICONS.iter() {
            write!(
                svg,
                r#"<symbol id="provider-{id}" viewBox="0 0 {v} {v}">{}</symbol>"#,
                icon.body,
                v = icon.view
            )
            .expect("writing to String cannot fail");
        }
        svg.push_str("</svg>");
        svg
    });
    &SPRITE
}
