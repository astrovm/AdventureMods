//! Shadow Recompiled mods. The native loader uses directory names in profile order.
use super::types::{ModEntry, ModLink, ModPreset, ModSource};
use crate::{tr_noop, trf};
use anyhow::bail;

macro_rules! shadow_mod {
    ($name:literal, $slug:literal, $dir:literal, $id:literal, $image:literal, $description:expr) => {
        ModEntry {
            name: $name,
            slug: $slug,
            dir_name: Some($dir),
            source: ModSource::GameBananaItem {
                item_type: "Mod",
                item_id: $id,
            },
            description: $description,
            full_description: None,
            pictures: &[concat!(
                "/io/github/astrovm/AdventureMods/resources/images/shadow/",
                $image,
                ".jpg"
            )],
            links: &[ModLink {
                label: "GameBanana",
                url: concat!("https://gamebanana.com/mods/", stringify!($id)),
            }],
        }
    };
}

const fn flashbacks(tag: &'static str) -> ModEntry {
    ModEntry {
        source: ModSource::GameBananaVariant {
            item_type: "Mod",
            item_id: 747389,
            tag,
        },
        ..shadow_mod!(
            "Remastered Flashbacks",
            "remastered-flashbacks",
            "Remastered Flashbacks",
            747389,
            "flashbacks",
            tr_noop!("Sharper flashbacks matched to your screen's aspect ratio.")
        )
    }
}

pub const RECOMMENDED_MODS: &[ModEntry] = &[
    shadow_mod!(
        "Shadow Reloaded",
        "shadow-reloaded",
        "reloaded",
        741459,
        "reloaded",
        tr_noop!(
            "Reworks missions and unlocks Last Story after three endings. Includes Model Fixes."
        )
    ),
    shadow_mod!(
        "UI Fixes",
        "ui-fixes",
        "ui-fixes",
        745199,
        "ui-fixes",
        tr_noop!("Fixes seams, alignment and number fonts on the HUD.")
    ),
    shadow_mod!(
        "Model Fixes",
        "model-fixes",
        "model-fixes",
        744779,
        "model-fixes",
        tr_noop!("Fixes transparency, lighting and animation defects in character models.")
    ),
    shadow_mod!(
        "SFX Overhaul",
        "sfx-overhaul",
        "SFX Overhaul",
        753099,
        "sfx",
        tr_noop!("Restores missing sound effects from the GameCube version.")
    ),
    shadow_mod!(
        "High(er) Res Textures",
        "higher-res-textures",
        "High-Res",
        742607,
        "textures",
        tr_noop!("Replaces selected textures with higher resolution versions.")
    ),
    flashbacks("16x9"),
    shadow_mod!(
        "A Rank Stars Fix",
        "a-rank-stars-fix",
        "All A Rank Star fix",
        754989,
        "rank-stars",
        tr_noop!("Keeps rank stars from covering the stage previews.")
    ),
    shadow_mod!(
        "Adventure Camera",
        "adventure-camera",
        "ShadowAdventureCamera",
        742645,
        "camera",
        tr_noop!("Moves the camera closer to Shadow, like in Sonic Adventure 2.")
    ),
    shadow_mod!(
        "Shadow Retranslated",
        "shadow-retranslated",
        "Shadow Retranslated Recomp Port",
        745724,
        "retranslated",
        tr_noop!("Offers an alternative English translation of the original script.")
    ),
];

pub const PRESETS: &[ModPreset] = &[
    ModPreset {
        name: "Shadow Reloaded",
        description: tr_noop!(
            "Reworked missions, faster progression and improved graphics and sound."
        ),
        mod_names: &[
            "Shadow Reloaded",
            "SFX Overhaul",
            "High(er) Res Textures",
            "Remastered Flashbacks",
        ],
    },
    ModPreset {
        name: "Original Enhanced",
        description: tr_noop!(
            "Keeps the original gameplay and improves the graphics, HUD and sound."
        ),
        mod_names: &[
            "UI Fixes",
            "Model Fixes",
            "SFX Overhaul",
            "High(er) Res Textures",
            "Remastered Flashbacks",
            "A Rank Stars Fix",
        ],
    },
];

fn field<'a>(ini: &'a str, key: &str) -> Option<&'a str> {
    ini.trim_start_matches('\u{feff}').lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        (name.trim().eq_ignore_ascii_case(key))
            .then(|| value.trim())
            .filter(|s| !s.is_empty())
    })
}

/// The six Flashbacks archives declare their exact aspect ratio in Name.
/// This works without a network connection and after the mod folder is renamed.
pub(super) fn matches_archive(entry: &ModEntry, descriptor: &str) -> bool {
    if identify(descriptor).is_none_or(|found| found.slug != entry.slug) {
        return false;
    }
    match entry.source {
        ModSource::GameBananaVariant { tag, .. } => field(descriptor, "Name")
            .and_then(|name| name.split_whitespace().next())
            .is_some_and(|ratio| ratio.eq_ignore_ascii_case(tag)),
        _ => true,
    }
}

/// Match the metadata published with each mod, independent of the folder
/// name the player chose. Some archives omit the GameBanana ID or ModID.
pub(super) fn identify(ini: &str) -> Option<&'static ModEntry> {
    let value = |key: &str| field(ini, key);
    let name = value("Name")?;
    let id = value("ModID");
    let item = value("GameBananaItemId").and_then(|s| s.parse::<u32>().ok());
    RECOMMENDED_MODS.iter().find(|entry| {
        if let Some(item) = item {
            return matches!(entry.source, ModSource::GameBananaItem {item_id, ..}
                | ModSource::GameBananaVariant {item_id, ..} if item_id == item);
        }
        let (mod_id, title) = match entry.slug {
            "shadow-reloaded" => ("shthr.reloaded", entry.name),
            "ui-fixes" => ("shthr.UIFixes", entry.name),
            "model-fixes" => ("shthr.ModelFixes", entry.name),
            "a-rank-stars-fix" => ("shthr.ARankStarFix", "A Rank Star Fix"),
            "adventure-camera" => (
                "custom.shadowrecomp.adventurecamera",
                "Adventure Framing - Physical Camera",
            ),
            "shadow-retranslated" => (
                "shthr.ShadowTheHedgehogRetranslated(Recompport)",
                "Shadow The Hedgehog Retranslated (Recomp port)",
            ),
            "higher-res-textures" => ("", "High-Res"),
            _ => ("", entry.name),
        };
        id.is_some_and(|s| mod_id.eq_ignore_ascii_case(s)) || name.eq_ignore_ascii_case(title)
    })
}

/// Reloaded includes the model fixes and replaces HUD, stage select, camera
/// and English text files that the other four mods would also replace.
pub fn conflicts(left: &ModEntry, right: &ModEntry) -> bool {
    let overlaps = |slug: &str| {
        matches!(
            slug,
            "ui-fixes"
                | "model-fixes"
                | "a-rank-stars-fix"
                | "adventure-camera"
                | "shadow-retranslated"
        )
    };
    (left.slug == "shadow-reloaded" && overlaps(right.slug))
        || (right.slug == "shadow-reloaded" && overlaps(left.slug))
}

pub fn check_selection(mods: &[&ModEntry]) -> anyhow::Result<()> {
    for (index, entry) in mods.iter().enumerate() {
        if let Some(other) = mods[..index].iter().find(|other| conflicts(entry, other)) {
            bail!(trf!(
                "{first} and {second} replace the same files. Choose one or use a preset.",
                first = other.name,
                second = entry.name
            ));
        }
    }
    Ok(())
}

/// Pick the nearest available aspect ratio, including nonstandard widths such
/// as 3440x1440. With no display information, keep the catalog's 16:9 default.
pub fn for_display(entry: &ModEntry, width: u32, height: u32) -> &ModEntry {
    static VARIANTS: &[(f64, ModEntry)] = &[
        (5.0 / 4.0, flashbacks("5x4")),
        (4.0 / 3.0, flashbacks("4x3")),
        (16.0 / 10.0, flashbacks("16x10")),
        (16.0 / 9.0, flashbacks("16x9")),
        (21.0 / 9.0, flashbacks("21x9")),
        (32.0 / 9.0, flashbacks("32x9")),
    ];
    if entry.slug != "remastered-flashbacks" || width == 0 || height == 0 {
        return entry;
    }
    let aspect = f64::from(width) / f64::from(height);
    let distance = |ratio: f64| (ratio - aspect).abs();
    VARIANTS
        .iter()
        .min_by(|a, b| distance(a.0).total_cmp(&distance(b.0)))
        .map_or(entry, |(_, variant)| variant)
}

#[cfg(test)]
mod tests {
    use super::*;
    crate::recommended_mods_tests!(9);

    #[test]
    fn metadata_matches_the_nine_archives_and_manual_folder_renames() {
        let samples = [
            ("Name=Shadow Reloaded", "shadow-reloaded"),
            ("Name=UI Fixes", "ui-fixes"),
            ("Name=Model Fixes", "model-fixes"),
            (
                "Name=SFX Overhaul\r\nGameBananaItemId=753099",
                "sfx-overhaul",
            ),
            ("Name=High-Res", "higher-res-textures"),
            (
                "Name=16x10 Remastered Flashbacks\nGameBananaItemId=747389",
                "remastered-flashbacks",
            ),
            ("Name=A Rank Star Fix", "a-rank-stars-fix"),
            (
                "Name=Adventure Framing - Physical Camera",
                "adventure-camera",
            ),
            (
                "Name=Shadow The Hedgehog Retranslated (Recomp port)",
                "shadow-retranslated",
            ),
            (
                "\u{feff}nAmE = Shadow Reloaded\r\nVersion=1.2",
                "shadow-reloaded",
            ),
            ("[Mod]\nName=Custom\nmodid=shthr.UIFixes", "ui-fixes"),
            ("Name=Custom\nModID=shthr.ModelFixes", "model-fixes"),
            ("Name=Custom\nModID=shthr.ARankStarFix", "a-rank-stars-fix"),
            (
                "Name=Custom\nModID=custom.shadowrecomp.adventurecamera",
                "adventure-camera",
            ),
            (
                "Name=Custom\nModID=shthr.ShadowTheHedgehogRetranslated(Recompport)",
                "shadow-retranslated",
            ),
        ];
        for (ini, slug) in samples {
            assert_eq!(identify(ini).map(|entry| entry.slug), Some(slug), "{ini}");
        }
        for ini in [
            "Name=Shadow Reloaded\nGameBananaItemId=42",
            "ModID=shthr.reloaded",
            "Name=Personal\nModID=  ",
            "Name=Personal\nGameBananaItemId=no",
        ] {
            assert!(identify(ini).is_none(), "{ini}");
        }
    }

    #[test]
    fn flashbacks_requires_both_the_mod_and_the_selected_ratio() {
        let ratios = ["4x3", "5x4", "16x9", "16x10", "21x9", "32x9"];
        for expected in ratios {
            let entry = flashbacks(expected);
            for actual in ratios {
                let ini = format!(
                    "Name={actual} Remastered Flashbacks\r\nModID=shthr.{actual}RemasteredFlashbacks\r\nGameBananaItemId=747389\r\n"
                );
                assert_eq!(matches_archive(&entry, &ini), expected == actual);
            }
            assert!(!matches_archive(
                &entry,
                "Name=Remastered Flashbacks\nGameBananaItemId=747389"
            ));
            assert!(!matches_archive(
                &entry,
                &format!("Name={expected} Other\nGameBananaItemId=741459")
            ));
        }
    }

    #[test]
    fn aspect_ratios_use_matching_archives() {
        let entry = &RECOMMENDED_MODS[5];
        for (width, height, tag) in [
            (1280, 800, "16x10"),
            (1920, 1080, "16x9"),
            (1280, 1024, "5x4"),
            (1024, 768, "4x3"),
            (3440, 1440, "21x9"),
            (5120, 1440, "32x9"),
            (0, 1080, "16x9"),
            (1280, 0, "16x9"),
        ] {
            assert_eq!(
                for_display(entry, width, height).source,
                ModSource::GameBananaVariant {
                    item_type: "Mod",
                    item_id: 747389,
                    tag
                }
            );
        }
        let other = &RECOMMENDED_MODS[0];
        assert!(std::ptr::eq(for_display(other, 1280, 800), other));
    }

    #[test]
    fn both_presets_include_the_shared_improvements_and_no_other_mods() {
        for (preset, extras) in PRESETS.iter().zip([
            &["Shadow Reloaded"][..],
            &["UI Fixes", "Model Fixes", "A Rank Stars Fix"],
        ]) {
            let mut expected = vec![
                "SFX Overhaul",
                "High(er) Res Textures",
                "Remastered Flashbacks",
            ];
            expected.extend_from_slice(extras);
            let mut actual = preset.mod_names.to_vec();
            actual.sort_unstable();
            expected.sort_unstable();
            assert_eq!(actual, expected);
            assert!(
                actual
                    .iter()
                    .all(|name| RECOMMENDED_MODS.iter().any(|entry| entry.name == *name))
            );
        }
    }

    #[test]
    fn all_selections_reject_exactly_the_known_collisions_in_either_order() {
        let entries = RECOMMENDED_MODS;
        for mask in 0..1_u16 << entries.len() {
            let selected: Vec<_> = entries
                .iter()
                .enumerate()
                .filter_map(|(i, m)| (mask & (1 << i) != 0).then_some(m))
                .collect();
            let incompatible = mask & 1 != 0 && mask & 0b111_000_110 != 0;
            assert_eq!(
                check_selection(&selected).is_err(),
                incompatible,
                "{mask:09b}"
            );
            for (i, a) in selected.iter().enumerate() {
                for b in &selected[i..] {
                    assert_eq!(conflicts(a, b), conflicts(b, a));
                }
            }
        }
        let entry = flashbacks("4x3");
        assert_eq!(entry.dir_name, Some("Remastered Flashbacks"));
        assert_eq!(entry.name, RECOMMENDED_MODS[5].name);
        assert_eq!(entry.slug, "remastered-flashbacks");
        assert_eq!(
            entry.source,
            ModSource::GameBananaVariant {
                item_type: "Mod",
                item_id: 747389,
                tag: "4x3"
            }
        );
    }
}
