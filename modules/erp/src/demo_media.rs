//! The pictures and the 3D model of the demo catalogue: renders of the design system's own
//! procedural models, written by `UILayout/shop/tools/demo-media/render.mjs`.

use storeapi::LocalText;

pub(crate) struct DemoFile {
    pub(crate) bytes: &'static [u8],
    pub(crate) alt: LocalText,
}

pub(crate) struct DemoMedia {
    pub(crate) external_ref: String,
    pub(crate) files: Vec<DemoFile>,
}

macro_rules! demo_file {
    ($($name:literal),+) => {
        include_bytes!(concat!("../demo-media/", $($name),+)).as_slice()
    };
}

macro_rules! views {
    ($external_ref:literal, $name:literal) => {
        (
            $external_ref,
            [demo_file!($name, "-1.webp"), demo_file!($name, "-2.webp")],
        )
    };
}

const PICTURES: &[(&str, [&[u8]; 2])] = &[
    views!("KOVAN-CHEF-210-OAK-SATIN", "chef-oak-satin"),
    views!("KOVAN-CHEF-210-OAK-FORGE", "chef-oak-forge"),
    views!("KOVAN-CHEF-210-WALNUT-SATIN", "chef-walnut-satin"),
    views!("KOVAN-CHEF-210-WALNUT-FORGE", "chef-walnut-forge"),
    views!("KOVAN-PAN-CARBON-24", "pan-24"),
    views!("KOVAN-PAN-CARBON-28", "pan-28"),
    views!("KOVAN-PAN-CARBON-32", "pan-32"),
    views!("KOVAN-HATCHET-OAK", "hatchet-oak"),
    views!("KOVAN-HATCHET-WALNUT", "hatchet-walnut"),
    views!("KOVAN-HATCHET-ASH", "hatchet-ash"),
    views!("KOVAN-FIRE-POKER", "poker"),
];

/// The one product with a 3D model, which shows that product's own wood and finish.
const MODEL: (&str, &[u8]) = ("KOVAN-CHEF-210-OAK-SATIN", demo_file!("chef-oak-satin.glb"));

fn alt(pl: &str, en: &str, title: &LocalText) -> LocalText {
    let named = |what: &str, name: &Option<String>| name.as_ref().map(|n| format!("{what}: {n}"));
    LocalText {
        pl: named(pl, &title.pl),
        en: named(en, &title.en),
    }
}

/// The media of each demo product, the pictures first.
pub(crate) fn media() -> Vec<DemoMedia> {
    let products = crate::demo::catalogue();
    PICTURES
        .iter()
        .filter_map(|(external_ref, pictures)| {
            let title = &products
                .iter()
                .find(|p| p.external_ref == *external_ref)?
                .details
                .texts
                .title;
            let mut files = vec![
                DemoFile {
                    bytes: pictures[0],
                    alt: alt("Render", "Render", title),
                },
                DemoFile {
                    bytes: pictures[1],
                    alt: alt("Render, drugie ujęcie", "Render, second view", title),
                },
            ];
            if *external_ref == MODEL.0 {
                files.push(DemoFile {
                    bytes: MODEL.1,
                    alt: alt("Model 3D", "3D model", title),
                });
            }
            Some(DemoMedia {
                external_ref: (*external_ref).to_owned(),
                files,
            })
        })
        .collect()
}
