//! Pure jar-item lore formatting and occupant-list refresh decision logic.
//!
//! Java: `JarItems.lore`, `JarItems.updateOccupants`, `JarItemLoreService`.

use crate::assembly::JarAssembly;
use crate::ids::JarId;
use crate::spectator_recovery::GameMode;
use std::cmp::Ordering;
use std::collections::HashSet;

/// Snapshot of one occupant used to compute visible jar-item occupant names.
///
/// Java: `Player` fields inspected by `JarItemLoreService.playerNames`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Occupant<'a> {
    /// Player username.
    pub name: &'a str,
    /// Player current game mode.
    pub game_mode: GameMode,
    /// Whether the player is currently dead.
    pub dead: bool,
}

/// Builds the plain-text lore lines for a jar item.
///
/// - When `id` is `None` (unbound/crafted jar), returns only the 2 description/footprint lines
///   and does not inspect `occupants`.
/// - When `id` is `Some`, filters out blank names, deduplicates exact (case-sensitive) duplicates,
///   sorts case-insensitively with natural code-point tie-break, and appends the occupant section.
///
/// Java: `JarItems.lore`.
#[must_use]
pub fn lore(id: Option<JarId>, assembly: &JarAssembly, occupants: &[String]) -> Vec<String> {
    let dimensions = format!(
        "{}x{}x{}",
        assembly.width(),
        assembly.height(),
        assembly.depth()
    );
    let mut lines = Vec::new();
    lines.push(if id.is_none() {
        "Place to create a miniature world".to_owned()
    } else {
        "Contains a persistent miniature world".to_owned()
    });
    lines.push(format!(
        "Footprint: {dimensions}, parts: {}",
        assembly.parts().len()
    ));
    if id.is_none() {
        return lines;
    }

    let mut seen: HashSet<&str> = HashSet::new();
    let mut visible_names: Vec<&str> = Vec::new();
    for name in occupants {
        let s = name.as_str();
        if s.trim().is_empty() {
            continue;
        }
        if seen.insert(s) {
            visible_names.push(s);
        }
    }
    visible_names.sort_by(|a, b| cmp_case_insensitive(a, b).then_with(|| a.cmp(b)));

    if visible_names.is_empty() {
        lines.push("Players inside: None".to_owned());
    } else {
        lines.push(format!("Players inside ({}):", visible_names.len()));
        for name in visible_names {
            lines.push(format!("- {name}"));
        }
    }
    lines
}

/// Reports whether a player with the given game mode and death state is shown in jar item lore.
///
/// Java: `JarItemLoreService.isVisible`.
#[must_use]
pub const fn is_visible(game_mode: GameMode, dead: bool) -> bool {
    !matches!(game_mode, GameMode::Spectator) && !dead
}

/// Filters occupants by [`is_visible`] and returns their names sorted case-insensitively.
///
/// Java: `JarItemLoreService.playerNames`.
#[must_use]
pub fn visible_occupant_names(occupants: &[Occupant<'_>]) -> Vec<String> {
    let mut names: Vec<String> = occupants
        .iter()
        .filter(|o| is_visible(o.game_mode, o.dead))
        .map(|o| o.name.to_owned())
        .collect();
    names.sort_by(|a, b| cmp_case_insensitive(a, b));
    names
}

/// Pure decision logic for `JarItems.updateOccupants`: returns `Some(new_lore)` only when `id`
/// is `Some` and the computed lore differs from `current_lore`.
///
/// Java: `JarItems.updateOccupants`.
#[must_use]
pub fn updated_lore_if_changed(
    id: Option<JarId>,
    assembly: &JarAssembly,
    occupants: &[String],
    current_lore: Option<&[String]>,
) -> Option<Vec<String>> {
    id?;
    let updated = lore(id, assembly, occupants);
    if current_lore == Some(updated.as_slice()) {
        None
    } else {
        Some(updated)
    }
}

/// Drops `None` entries and deduplicates jar ids preserving first-occurrence order.
///
/// Java: `JarItemLoreService.refresh(Collection<UUID>)`.
#[must_use]
pub fn dedupe_refresh_ids(ids: &[Option<JarId>]) -> Vec<JarId> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids.iter().flatten().copied() {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

/// Case-insensitive comparison matching Java `String.CASE_INSENSITIVE_ORDER`.
#[must_use]
pub fn cmp_case_insensitive(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars();
    let mut ib = b.chars();
    loop {
        match (ia.next(), ib.next()) {
            (Some(ca), Some(cb)) => {
                if ca == cb {
                    continue;
                }
                let ua = ca.to_uppercase().next().unwrap_or(ca);
                let ub = cb.to_uppercase().next().unwrap_or(cb);
                if ua == ub {
                    continue;
                }
                let la = ua.to_lowercase().next().unwrap_or(ua);
                let lb = ub.to_lowercase().next().unwrap_or(ub);
                if la != lb {
                    return la.cmp(&lb);
                }
            }
            (Some(_), None) => return Ordering::Greater,
            (None, Some(_)) => return Ordering::Less,
            (None, None) => return Ordering::Equal,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_id() -> JarId {
        JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap()
    }

    // Ported from JarItemsTest.java:11-19
    #[test]
    fn persistent_jar_lore_lists_players_in_stable_order() {
        let lines = lore(
            Some(test_id()),
            &JarAssembly::single(),
            &["zoe".to_owned(), "Alex".to_owned()],
        );

        assert_eq!(lines[2], "Players inside (2):");
        assert_eq!(lines[3], "- Alex");
        assert_eq!(lines[4], "- zoe");
    }

    // Ported from JarItemsTest.java:21-26
    #[test]
    fn persistent_jar_lore_shows_when_no_live_players_are_inside() {
        let lines = lore(Some(test_id()), &JarAssembly::single(), &[]);

        assert_eq!(lines[2], "Players inside: None");
    }

    // Ported from JarItemsTest.java:28-33
    #[test]
    fn unbound_recipe_jar_does_not_have_an_occupant_section() {
        let lines = lore(None, &JarAssembly::single(), &["Alex".to_owned()]);

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "Place to create a miniature world");
        assert_eq!(lines[1], "Footprint: 1x1x1, parts: 1");
    }

    // Ported from JarItemLoreServiceTest.java:10-17
    #[test]
    fn only_live_non_spectator_players_are_visible() {
        assert!(is_visible(GameMode::Survival, false));
        assert!(is_visible(GameMode::Creative, false));
        assert!(is_visible(GameMode::Adventure, false));
        assert!(!is_visible(GameMode::Spectator, false));
        assert!(!is_visible(GameMode::Survival, true));
    }

    // Spec §17 #42: Case-sensitive dedup ("alex" and "Alex" both appear), case-insensitive sort with natural tie-break
    #[test]
    fn quirk_lore_case_sensitive_dedup_and_tiebreak() {
        let lines = lore(
            Some(test_id()),
            &JarAssembly::single(),
            &[
                "alex".to_owned(),
                "Alex".to_owned(),
                "alex".to_owned(),
                "   ".to_owned(),
                "".to_owned(),
            ],
        );
        assert_eq!(
            lines,
            vec![
                "Contains a persistent miniature world",
                "Footprint: 1x1x1, parts: 1",
                "Players inside (2):",
                "- Alex",
                "- alex",
            ]
        );
    }

    // Spec §17 #43: updateOccupants returns None when lore already identical or jar is unbound
    #[test]
    fn quirk_lore_no_update_when_identical() {
        let single = JarAssembly::single();
        let occ = vec!["Alex".to_owned()];
        let initial = lore(Some(test_id()), &single, &occ);
        assert_eq!(
            updated_lore_if_changed(Some(test_id()), &single, &occ, Some(&initial)),
            None
        );
        assert!(
            updated_lore_if_changed(Some(test_id()), &single, &[], Some(&initial)).is_some()
        );
        assert_eq!(updated_lore_if_changed(None, &single, &occ, None), None);
    }

    #[test]
    fn visible_occupant_names_and_dedupe_refresh_ids_work() {
        let names = visible_occupant_names(&[
            Occupant { name: "zoe", game_mode: GameMode::Survival, dead: false },
            Occupant { name: "Ghost", game_mode: GameMode::Spectator, dead: false },
            Occupant { name: "Dead", game_mode: GameMode::Creative, dead: true },
            Occupant { name: "Alex", game_mode: GameMode::Adventure, dead: false },
        ]);
        assert_eq!(names, vec!["Alex", "zoe"]);

        let a = JarId::from_u128(1);
        let b = JarId::from_u128(2);
        assert_eq!(dedupe_refresh_ids(&[None, Some(b), Some(a), Some(b), None]), vec![b, a]);
    }
}
