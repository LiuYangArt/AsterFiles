pub(crate) fn next_home_card_id(
    sections: &[Vec<String>],
    columns: usize,
    current: &str,
    dx: i32,
    dy: i32,
) -> Option<String> {
    let cols = columns.max(1);
    let non_empty = sections
        .iter()
        .filter(|section| !section.is_empty())
        .collect::<Vec<_>>();
    if non_empty.is_empty() {
        return None;
    }
    let flat = non_empty
        .iter()
        .flat_map(|section| section.iter())
        .collect::<Vec<_>>();
    if current.is_empty() {
        return flat.first().map(|id| (*id).clone());
    }
    if dx != 0 {
        let pos = flat.iter().position(|id| id.as_str() == current)?;
        let next = (pos as isize + dx as isize).clamp(0, flat.len() as isize - 1) as usize;
        return Some(flat[next].clone());
    }
    if dy == 0 {
        return Some(current.to_owned());
    }
    let Some((sec_idx, item_idx)) = non_empty.iter().enumerate().find_map(|(s, section)| {
        section
            .iter()
            .position(|id| id.as_str() == current)
            .map(|i| (s, i))
    }) else {
        return flat.first().map(|id| (*id).clone());
    };
    let section = non_empty[sec_idx];
    let col = item_idx % cols;
    if dy > 0 {
        let next_in_section = item_idx + cols;
        if next_in_section < section.len() {
            return Some(section[next_in_section].clone());
        }
        let row_end = ((item_idx / cols) + 1) * cols;
        if row_end < section.len() {
            return Some(section[section.len() - 1].clone());
        }
        if let Some(next_section) = non_empty.get(sec_idx + 1) {
            let target = col.min(next_section.len() - 1);
            return Some(next_section[target].clone());
        }
        return Some(section[item_idx].clone());
    }
    if item_idx >= cols {
        return Some(section[item_idx - cols].clone());
    }
    if sec_idx > 0 {
        let prev_section = non_empty[sec_idx - 1];
        let last_row_start = ((prev_section.len() - 1) / cols) * cols;
        let target = (last_row_start + col).min(prev_section.len() - 1);
        return Some(prev_section[target].clone());
    }
    Some(section[item_idx].clone())
}

pub(crate) fn next_sidebar_item(
    items: &[(i32, String)],
    current_id: &str,
    delta: i32,
) -> Option<(i32, String)> {
    if items.is_empty() {
        return None;
    }
    if current_id.is_empty() {
        return if delta >= 0 {
            items.first().cloned()
        } else {
            items.last().cloned()
        };
    }
    let Some(pos) = items.iter().position(|(_, id)| id == current_id) else {
        return items.first().cloned();
    };
    let next = (pos as isize + delta as isize).rem_euclid(items.len() as isize) as usize;
    items.get(next).cloned()
}

pub(crate) fn next_settings_section(current: i32, delta: i32, debug_enabled: bool) -> i32 {
    let sections: &[i32] = if debug_enabled {
        &[0, 1, 2, 3, 4]
    } else {
        &[0, 1, 2, 4]
    };
    let pos = sections
        .iter()
        .position(|value| *value == current)
        .unwrap_or(0);
    let next = (pos as isize + delta as isize).rem_euclid(sections.len() as isize) as usize;
    sections[next]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_208_home_card_navigation_roams_within_and_across_sections() {
        let sections = vec![
            vec!["qa:1".to_owned(), "qa:2".to_owned(), "qa:3".to_owned()],
            vec!["drv:c".to_owned(), "drv:d".to_owned()],
        ];
        assert_eq!(
            next_home_card_id(&sections, 2, "", 1, 0).as_deref(),
            Some("qa:1")
        );
        assert_eq!(
            next_home_card_id(&sections, 2, "qa:1", 1, 0).as_deref(),
            Some("qa:2")
        );
        assert_eq!(
            next_home_card_id(&sections, 2, "qa:1", 0, 1).as_deref(),
            Some("qa:3")
        );
        assert_eq!(
            next_home_card_id(&sections, 2, "qa:3", 0, 1).as_deref(),
            Some("drv:c")
        );
        assert_eq!(
            next_home_card_id(&sections, 2, "drv:d", 0, -1).as_deref(),
            Some("qa:3")
        );
    }

    #[test]
    fn issue_208_sidebar_and_settings_navigation_wrap_cleanly() {
        let items = vec![
            (0, "home".to_owned()),
            (0, "downloads".to_owned()),
            (1, "drive:c".to_owned()),
        ];
        assert_eq!(
            next_sidebar_item(&items, "", 1),
            Some((0, "home".to_owned()))
        );
        assert_eq!(
            next_sidebar_item(&items, "drive:c", 1),
            Some((0, "home".to_owned()))
        );
        assert_eq!(
            next_sidebar_item(&items, "home", -1),
            Some((1, "drive:c".to_owned()))
        );

        assert_eq!(next_settings_section(2, 1, false), 4);
        assert_eq!(next_settings_section(4, 1, false), 0);
        assert_eq!(next_settings_section(2, 1, true), 3);
    }
}
