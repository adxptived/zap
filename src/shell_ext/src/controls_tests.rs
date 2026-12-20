//! Exercise the same insertion policy and selection validator as the shell
//! handlers with deterministic in-memory substitutes for only the OS calls.

use crate::paths::selection::{complete, resolve_cida};
use crate::query::{Insert, Query};
use crate::settings::{Language, MenuAction, MenuLayout, ShellMenuConfig};
use std::path::PathBuf;
use MenuAction::{Dialog, QuickDelete, Recycle};

fn request() -> Query {
    Query {
        index: 7,
        first: 100,
        last: 103,
        flags: 0,
        has_selection: true,
    }
}

#[test]
fn command_ranges_cover_exact_high_short_and_reversed_windows() {
    let mut cases = 0;
    for layout in [MenuLayout::Submenu, MenuLayout::Flat] {
        for mask in 1..=7 {
            let cfg = ShellMenuConfig {
                layout,
                show_dialog: mask & 1 != 0,
                show_recycle: mask & 2 != 0,
                show_quick_delete: mask & 4 != 0,
                ..Default::default()
            };
            let expected: Vec<_> = [Dialog, Recycle, QuickDelete]
                .into_iter()
                .enumerate()
                .filter_map(|(i, a)| (mask & (1 << i) != 0).then_some(a))
                .collect();
            let grouped = layout == MenuLayout::Submenu;
            let needed = expected.len() as u32 + u32::from(grouped);
            for (first, last, ok) in [
                (100, 100 + needed - 1, true),
                (u32::MAX - (needed - 1), u32::MAX, true),
                (100, 100 + needed - 2, false),
                (u32::MAX, 0, false),
            ] {
                let mut actions = vec![QuickDelete; 8];
                let mut steps = Vec::new();
                let used = Query {
                    first,
                    last,
                    ..request()
                }
                .populate(&cfg, &mut actions, |step| {
                    steps.push(step);
                    true
                });
                cases += 1;
                if !ok {
                    assert_eq!(used, 0);
                    assert!(actions.is_empty() && steps.is_empty());
                    continue;
                }
                assert_eq!(used, needed);
                assert_eq!(actions, expected);
                assert_eq!(steps[0], Insert::Begin { grouped });
                let mut pos = if grouped { 0 } else { 7 };
                let mut index = 1;
                for (i, &action) in expected.iter().enumerate() {
                    if grouped && action == QuickDelete && i > 0 {
                        assert_eq!(steps[index], Insert::Separator { pos });
                        pos += 1;
                        index += 1;
                    }
                    assert_eq!(
                        steps[index],
                        Insert::Item {
                            pos,
                            id: first + i as u32,
                            action
                        }
                    );
                    pos += 1;
                    index += 1;
                }
                if grouped {
                    assert_eq!(steps[index], Insert::Attach { pos: 7, id: last });
                    assert!(actions.get((last - first) as usize).is_none());
                    index += 1;
                }
                assert_eq!(steps.len(), index);
            }
        }
    }
    assert_eq!(cases, 56);
    println!("RANGES\t{cases}\tPASS");
}

#[test]
fn failed_insertions_never_publish_a_hidden_or_incomplete_group() {
    let mut cases = 0;
    for (layout, step_count) in [(MenuLayout::Flat, 4usize), (MenuLayout::Submenu, 6usize)] {
        let cfg = ShellMenuConfig {
            layout,
            ..Default::default()
        };
        for fail in 0..step_count {
            let mut actions = vec![QuickDelete; 3];
            let mut n = 0;
            let used = request().populate(&cfg, &mut actions, |_| {
                let ok = n != fail;
                n += 1;
                ok
            });
            assert_eq!(n, fail + 1);
            let expected = if layout == MenuLayout::Submenu {
                0
            } else {
                fail.saturating_sub(1usize)
            };
            assert_eq!(used as usize, expected);
            assert_eq!(actions, &[Dialog, Recycle, QuickDelete][..expected]);
            cases += 1;
        }
    }
    println!("INSERT_FAILURES\t{cases}\tPASS");
}

#[test]
fn repeated_query_invalidates_previous_commands_even_when_now_hidden() {
    let mut actions = Vec::new();
    let base = ShellMenuConfig::default();
    for (flags, has_selection, cfg) in [
        (1, true, base.clone()),
        (8, true, base.clone()),
        (0, false, base.clone()),
        (
            0,
            true,
            ShellMenuConfig {
                enabled: false,
                ..base.clone()
            },
        ),
        (
            0,
            true,
            ShellMenuConfig {
                shift_only: true,
                ..base.clone()
            },
        ),
        (
            0,
            true,
            ShellMenuConfig {
                show_dialog: false,
                show_recycle: false,
                show_quick_delete: false,
                ..base.clone()
            },
        ),
    ] {
        assert_eq!(request().populate(&base, &mut actions, |_| true), 4);
        assert_eq!(actions, vec![Dialog, Recycle, QuickDelete]);
        let hidden = Query {
            flags,
            has_selection,
            ..request()
        };
        assert_eq!(
            hidden.populate(&cfg, &mut actions, |_| panic!("must not touch host")),
            0
        );
        assert!(actions.is_empty());
    }
    let append = Query {
        index: u32::MAX,
        ..request()
    };
    let mut positions = Vec::new();
    append.populate(
        &ShellMenuConfig {
            layout: MenuLayout::Flat,
            ..base
        },
        &mut actions,
        |step| {
            if let Insert::Item { pos, .. } = step {
                positions.push(pos);
            }
            true
        },
    );
    assert_eq!(positions, vec![u32::MAX; 3]);
}

fn packet() -> Vec<u8> {
    // Out of physical order. Empty desktop parent then two 4-byte children.
    let mut bytes: Vec<u8> = [2u32, 16, 24, 18]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    bytes.extend([0, 0, 4, 0, 1, 0, 0, 0, 4, 0, 2, 0, 0, 0]);
    bytes
}

#[test]
fn cida_desktop_parent_keeps_child_order_and_rejects_partial_resolution() {
    let data = packet();
    let some = resolve_cida(&data, |parent, child| {
        assert_eq!(parent, &[0, 0]);
        assert_eq!(child.len(), 6);
        Some(child[2])
    });
    assert_eq!(some, Some(vec![2, 1]));
    assert_eq!(
        resolve_cida(&data, |_, child| (child[2] != 1).then_some(child[2])),
        None
    );
}

#[test]
fn cida_malformed_or_empty_child_never_hits_platform_resolver() {
    let data = packet();
    let mut cases = 0;
    for size in 0..data.len() {
        assert!(
            resolve_cida::<()>(&data[..size], |_, _| panic!("truncated data dispatched")).is_none()
        );
        cases += 1;
    }
    for (index, value) in [
        (0, 0),
        (0, u32::MAX),
        (4, 8),
        (4, 30),
        (8, 16),
        (8, 18),
        (8, 22),
        (12, 24),
        (12, u32::MAX),
        (12, 4),
        (12, 26),
    ] {
        let mut bad = data.clone();
        bad[index..index + 4].copy_from_slice(&value.to_le_bytes());
        assert!(resolve_cida::<()>(&bad, |_, _| panic!("bad offset dispatched")).is_none());
        cases += 1;
    }
    for tag in [0, 1, 42] {
        let mut bad = data.clone();
        bad[18] = tag; // Malformed *last* logical child: no prefix may be resolved.
        assert!(resolve_cida::<()>(&bad, |_, _| panic!("bad PIDL dispatched")).is_none());
        cases += 1;
    }
    println!("CIDA_INVALID\t{cases}\tPASS");
}

#[test]
fn unresolved_root_or_relative_items_disqualify_the_entire_selection() {
    let dir = std::env::temp_dir();
    assert!(dir.is_absolute());
    let one = dir.join("test 文件.txt");
    let two = dir.join("test 2");
    assert!(complete(&[one.clone(), two], 2));
    assert!(!complete(&[], 0));
    assert!(!complete(std::slice::from_ref(&one), 2));
    let root = one.ancestors().last().unwrap();
    for invalid in [
        PathBuf::new(),
        PathBuf::from("relative"),
        root.to_owned(),
        dir.join("..").join("other"),
    ] {
        assert!(!complete(&[one.clone(), invalid], 2));
    }
}

#[test]
fn help_text_in_both_languages_describes_the_correct_effect() {
    for (lang, terms) in [
        (
            Language::English,
            ["confirmation dialog", "Recycle Bin", "without confirmation"],
        ),
        (
            Language::Russian,
            ["окно подтверждения", "корзину", "без подтверждения"],
        ),
    ] {
        for (action, term) in [Dialog, Recycle, QuickDelete].into_iter().zip(terms) {
            assert!(action.help_text(lang).contains(term));
        }
    }
}

#[test]
fn cida_bounds_count_and_amplification_before_any_native_resolution() {
    use crate::paths::selection::{MAX_INPUT_PATHS, MAX_MEDIUM_BYTES};
    let build = |count: usize, parent_cb: u16| {
        let table_end = (count + 2) * 4;
        let mut data = (count as u32).to_le_bytes().to_vec();
        data.extend((table_end as u32).to_le_bytes());
        let first = table_end + parent_cb as usize + 2;
        for i in 0..count {
            data.extend(((first + i * 6) as u32).to_le_bytes());
        }
        data.extend(parent_cb.to_le_bytes());
        data.resize(first, 0);
        data.extend([4u8, 0, 1, 0, 0, 0].repeat(count));
        data
    };
    let ok = build(MAX_INPUT_PATHS, 0);
    let resolved = resolve_cida(&ok, |_, _| Some(1));
    assert_eq!(resolved.unwrap().len(), MAX_INPUT_PATHS);
    for bad in [
        build(MAX_INPUT_PATHS + 1, 0),
        build(MAX_INPUT_PATHS, 4096),
        build(1, u16::MAX),
        1_000_000u32.to_le_bytes().to_vec(),
        {
            let mut oversized = packet();
            oversized.resize(MAX_MEDIUM_BYTES + 1, 0);
            oversized
        },
    ] {
        assert!(resolve_cida::<()>(&bad, |_, _| panic!("over-limit call to shell")).is_none());
    }
}

#[test]
fn oversize_hint_is_localized_disabled_and_never_creates_a_verb() {
    for (language, phrase) in [
        (Language::English, "split"),
        (Language::Russian, "разбейте"),
    ] {
        let cfg = ShellMenuConfig {
            language,
            shift_only: true,
            ..Default::default()
        };
        let mut stale = vec![QuickDelete];
        for flags in [0, 1, 8, 0x101, 0x108] {
            let query = Query { flags, ..request() };
            assert_eq!(
                query.explain_limit(&cfg, &mut stale, |_, _, _| panic!("hidden menu")),
                0
            );
            assert!(stale.is_empty());
        }
        for success in [true, false] {
            let query = Query {
                flags: 0x100,
                ..request()
            };
            stale.push(QuickDelete);
            let ids = query.explain_limit(&cfg, &mut stale, |pos, id, label| {
                assert_eq!((pos, id), (7, 100));
                assert!(label.starts_with("Zap:") && label.contains(phrase));
                success
            });
            assert_eq!(ids, u32::from(success));
            assert!(stale.is_empty());
        }
    }
}
