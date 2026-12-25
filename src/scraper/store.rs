use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use futures::TryStreamExt as _;
use mongodb::bson::doc;

use crate::database::redemption_code::RedemptionCode;
use crate::games::Game;
use crate::global::Global;
use crate::notifier::discord::{self, NewCode};
use crate::scraper::sources::ParsedCode;
use crate::validator::hoyoverse_api;

const MAX_COOLDOWN_RETRIES: u32 = 5;

pub type SourceResult = (&'static str, anyhow::Result<Vec<ParsedCode>>);

#[derive(Debug, Clone, Copy)]
pub struct StoreOptions {
    pub uppercase: bool,
    pub validate: bool,
    pub sync_active: bool,
}

#[derive(Debug, PartialEq, Eq)]
struct MergedCode {
    code: String,
    rewards: Vec<String>,
    source: &'static str,
    group: usize,
}

#[derive(Debug)]
enum Verdict {
    Active,
    Inactive,
    Deferred,
}

fn join_groups(merged: &mut [MergedCode], members: &[usize]) {
    let groups: HashSet<usize> = members.iter().map(|&i| merged[i].group).collect();
    let Some(&target) = groups.iter().min() else {
        return;
    };
    for code in merged.iter_mut().filter(|c| groups.contains(&c.group)) {
        code.group = target;
    }
}

fn name_groups(
    merged: &mut [MergedCode],
    stored: &HashMap<String, String>,
) -> HashMap<String, String> {
    let mut by_stored_group: HashMap<&String, Vec<usize>> = HashMap::new();
    for (index, code) in merged.iter().enumerate() {
        if let Some(group) = stored.get(&code.code) {
            by_stored_group.entry(group).or_default().push(index);
        }
    }
    for members in by_stored_group.values() {
        join_groups(merged, members);
    }

    let mut members: HashMap<usize, Vec<&str>> = HashMap::new();
    for code in merged.iter() {
        members.entry(code.group).or_default().push(&code.code);
    }

    let mut names = HashMap::new();
    for codes in members.values() {
        let stored_name = codes.iter().filter_map(|c| stored.get(*c)).min();
        if codes.len() < 2 && stored_name.is_none() {
            continue;
        }
        let name = stored_name.map_or(codes[0], String::as_str);
        for code in codes {
            names.insert(code.to_string(), name.to_string());
        }
    }
    names
}

fn stale_groups(
    existing: &[RedemptionCode],
    names: &HashMap<String, String>,
) -> HashMap<String, (Vec<String>, Vec<String>)> {
    let mut stale: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    for code in existing {
        let Some(name) = names.get(&code.code) else {
            continue;
        };
        if code.group.as_ref() == Some(name) {
            continue;
        }
        let (codes, groups) = stale.entry(name.clone()).or_default();
        codes.push(code.code.clone());
        groups.extend(code.group.clone());
    }
    stale
}

fn collect_new_codes(
    discovered: Vec<NewCode>,
    names: &HashMap<String, String>,
    announced: &HashSet<String>,
) -> Vec<NewCode> {
    let mut positions: HashMap<&String, usize> = HashMap::new();
    let mut collected: Vec<NewCode> = Vec::new();

    for new in discovered {
        if let Some(name) = names.get(&new.code) {
            if announced.contains(name) {
                continue;
            }
            if let Some(&position) = positions.get(name) {
                collected[position].variants.push(new.code);
                continue;
            }
            positions.insert(name, collected.len());
        }
        collected.push(new);
    }

    collected
}

fn merge(results: Vec<SourceResult>, uppercase: bool) -> (Vec<MergedCode>, bool) {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut merged: Vec<MergedCode> = Vec::new();
    let mut all_ok = true;

    for (source, result) in results {
        match result {
            Ok(scraped) => {
                for parsed in scraped {
                    let mut members = Vec::new();
                    for name in std::iter::once(parsed.code).chain(parsed.variants) {
                        let code = if uppercase { name.to_uppercase() } else { name };
                        let index = *seen.entry(code.clone()).or_insert_with(|| {
                            merged.push(MergedCode {
                                code,
                                rewards: parsed.rewards.clone(),
                                source,
                                group: merged.len(),
                            });
                            merged.len() - 1
                        });
                        members.push(index);
                    }
                    join_groups(&mut merged, &members);
                }
            }
            Err(e) => {
                all_ok = false;
                tracing::error!(source, error = %e, "source scraper failed");
            }
        }
    }

    (merged, all_ok)
}

async fn verify(global: &Arc<Global>, game: Game, code: &str) -> Verdict {
    for _ in 0..=MAX_COOLDOWN_RETRIES {
        match hoyoverse_api::validate_code(global, game, code).await {
            Ok(resp) if resp.is_cooldown() => {
                tracing::warn!(code, "hit cooldown, retrying");
            }
            Ok(resp) if resp.is_code_valid() => return Verdict::Active,
            Ok(resp) if resp.is_expired() || resp.is_invalid() => return Verdict::Inactive,
            Ok(resp) if resp.is_credentials_error() => {
                tracing::warn!(
                    code,
                    retcode = resp.retcode,
                    "invalid credentials, storing unverified code as active"
                );
                return Verdict::Active;
            }
            Ok(resp) => {
                tracing::warn!(
                    code,
                    retcode = resp.retcode,
                    message = %resp.message,
                    "unexpected redeem response, deferring code"
                );
                return Verdict::Deferred;
            }
            Err(e) => {
                tracing::warn!(code, error = %e, "validation request failed, deferring code");
                return Verdict::Deferred;
            }
        }
    }

    tracing::warn!(code, "cooldown persisted, deferring code");
    Verdict::Deferred
}

pub async fn store_codes(
    global: &Arc<Global>,
    game: Game,
    results: Vec<SourceResult>,
    options: StoreOptions,
) -> anyhow::Result<()> {
    let (mut merged, all_ok) = merge(results, options.uppercase);

    if merged.is_empty() {
        return Ok(());
    }

    let collection = RedemptionCode::collection(&global.db, game);
    let total = merged.len();

    let candidates: Vec<String> = merged.iter().map(|c| c.code.clone()).collect();
    let stored: Vec<RedemptionCode> = collection
        .find(doc! { "code": { "$in": &candidates } })
        .await?
        .try_collect()
        .await?;
    let existing: HashSet<String> = stored.iter().map(|c| c.code.clone()).collect();
    let stored_groups: HashMap<String, String> = stored
        .iter()
        .filter_map(|c| Some((c.code.clone(), c.group.clone()?)))
        .collect();
    let names = name_groups(&mut merged, &stored_groups);
    let announced: HashSet<String> = stored
        .iter()
        .filter(|c| c.active)
        .filter_map(|c| names.get(&c.code).cloned())
        .collect();

    let mut regrouped = 0;
    for (name, (codes, groups)) in stale_groups(&stored, &names) {
        regrouped += collection
            .update_many(
                doc! { "$or": [
                    { "code": { "$in": codes } },
                    { "group": { "$in": groups } },
                ] },
                doc! { "$set": { "group": name } },
            )
            .await?
            .modified_count;
    }

    let validate = options.validate
        && global
            .config
            .validator
            .game_config(game)
            .is_some_and(|c| c.enabled)
        && game.redeem_endpoint().is_some();

    let mut discovered: Vec<NewCode> = Vec::new();
    let mut inserted = 0;

    for MergedCode {
        code,
        rewards,
        source,
        ..
    } in merged.into_iter().filter(|c| !existing.contains(&c.code))
    {
        let active = if validate {
            match verify(global, game, &code).await {
                Verdict::Active => true,
                Verdict::Inactive => false,
                Verdict::Deferred => continue,
            }
        } else {
            true
        };

        let doc = RedemptionCode {
            code: code.clone(),
            active,
            date: bson::DateTime::now(),
            rewards: rewards.clone(),
            source: source.to_string(),
            group: names.get(&code).cloned(),
        };

        if let Err(e) = collection.insert_one(doc).await {
            tracing::error!(code, error = %e, "failed to insert code");
            continue;
        }
        inserted += 1;

        if active {
            tracing::info!(code, source, "new code discovered");
            metrics::counter!("scraper_codes_discovered_total", "game" => game.slug()).increment(1);
            discovered.push(NewCode {
                code,
                variants: Vec::new(),
                rewards,
                source: source.to_string(),
            });
        } else {
            tracing::warn!(code, "code is invalid, storing as inactive");
            metrics::counter!("scraper_codes_invalid_total", "game" => game.slug()).increment(1);
        }
    }

    let (mut deactivated, mut reactivated) = (0, 0);
    if options.sync_active {
        if all_ok {
            deactivated = collection
                .update_many(
                    doc! { "active": true, "code": { "$nin": &candidates } },
                    doc! { "$set": { "active": false } },
                )
                .await?
                .modified_count;
            reactivated = collection
                .update_many(
                    doc! { "active": false, "code": { "$in": &candidates } },
                    doc! { "$set": { "active": true } },
                )
                .await?
                .modified_count;
        } else {
            tracing::warn!("skipping active sync because a source failed");
        }
    }

    tracing::info!(
        game = game.slug(),
        new = discovered.len(),
        inserted,
        deactivated,
        reactivated,
        regrouped,
        total,
        "scrape complete"
    );

    let new_codes = collect_new_codes(discovered, &names, &announced);
    if !new_codes.is_empty() {
        discord::notify_new_codes(global, game, &new_codes).await;
    }

    if inserted > 0 || deactivated > 0 || reactivated > 0 || regrouped > 0 {
        global.response_cache.remove(&game.codes_path()).await;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(code: &str, reward: &str) -> ParsedCode {
        ParsedCode {
            code: code.to_string(),
            variants: Vec::new(),
            rewards: vec![reward.to_string()],
        }
    }

    fn grouped(code: &str, variants: &[&str]) -> ParsedCode {
        ParsedCode {
            code: code.to_string(),
            variants: variants.iter().map(|v| v.to_string()).collect(),
            rewards: vec!["r".to_string()],
        }
    }

    fn stored(code: &str, group: Option<&str>) -> RedemptionCode {
        RedemptionCode {
            code: code.to_string(),
            active: true,
            date: bson::DateTime::from_millis(0),
            rewards: Vec::new(),
            source: "fandom".to_string(),
            group: group.map(ToOwned::to_owned),
        }
    }

    fn string_map(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn new_code(code: &str, variants: &[&str]) -> NewCode {
        NewCode {
            code: code.to_string(),
            variants: variants.iter().map(|v| v.to_string()).collect(),
            rewards: Vec::new(),
            source: "fandom".to_string(),
        }
    }

    #[test]
    fn first_source_wins_on_duplicate_codes() {
        let (merged, all_ok) = merge(
            vec![
                ("fandom", Ok(vec![parsed("abc", "fandom reward")])),
                (
                    "game8",
                    Ok(vec![parsed("ABC", "game8 reward"), parsed("XYZ", "x")]),
                ),
            ],
            true,
        );

        assert!(all_ok);
        assert_eq!(
            merged,
            vec![
                MergedCode {
                    code: "ABC".to_string(),
                    rewards: vec!["fandom reward".to_string()],
                    source: "fandom",
                    group: 0,
                },
                MergedCode {
                    code: "XYZ".to_string(),
                    rewards: vec!["x".to_string()],
                    source: "game8",
                    group: 1,
                },
            ]
        );
    }

    #[test]
    fn keeps_case_when_uppercase_is_disabled() {
        let (merged, _) = merge(
            vec![("tot_wiki", Ok(vec![parsed("MixedCase", "r")]))],
            false,
        );

        assert_eq!(merged[0].code, "MixedCase");
    }

    #[test]
    fn failed_source_clears_all_ok_but_keeps_other_codes() {
        let (merged, all_ok) = merge(
            vec![
                ("fandom", Err(anyhow::anyhow!("boom"))),
                ("game8", Ok(vec![parsed("ABC", "r")])),
            ],
            true,
        );

        assert!(!all_ok);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, "game8");
    }
    #[test]
    fn overlapping_groups_from_different_sources_are_joined() {
        let (mut merged, _) = merge(
            vec![
                (
                    "fandom",
                    Ok(vec![
                        grouped("A", &["B"]),
                        grouped("C", &[]),
                        grouped("X", &[]),
                    ]),
                ),
                ("crimson_witch", Ok(vec![grouped("c", &["b", "d"])])),
            ],
            true,
        );

        assert_eq!(
            name_groups(&mut merged, &HashMap::new()),
            string_map(&[("A", "A"), ("B", "A"), ("C", "A"), ("D", "A")])
        );
    }

    #[test]
    fn stored_group_name_survives_a_missing_source() {
        let (mut merged, _) = merge(
            vec![("crimson_witch", Ok(vec![grouped("B", &["C"])]))],
            true,
        );

        assert_eq!(
            name_groups(&mut merged, &string_map(&[("B", "A")])),
            string_map(&[("B", "A"), ("C", "A")])
        );
    }

    #[test]
    fn stored_groups_are_joined_when_a_source_links_them() {
        let (mut merged, _) = merge(
            vec![(
                "fandom",
                Ok(vec![grouped("B", &["D"]), grouped("E", &["F"])]),
            )],
            true,
        );
        let names = name_groups(
            &mut merged,
            &string_map(&[("B", "A"), ("D", "C"), ("E", "C")]),
        );

        assert_eq!(
            names,
            string_map(&[("B", "A"), ("D", "A"), ("E", "A"), ("F", "A")])
        );
    }

    #[test]
    fn only_records_with_an_outdated_group_are_stale() {
        let names = string_map(&[("A", "A"), ("B", "A"), ("C", "A")]);
        let stale = stale_groups(
            &[
                stored("A", Some("A")),
                stored("B", None),
                stored("C", Some("OLD")),
                stored("X", None),
            ],
            &names,
        );

        assert_eq!(
            stale,
            HashMap::from([(
                "A".to_string(),
                (
                    vec!["B".to_string(), "C".to_string()],
                    vec!["OLD".to_string()]
                )
            )])
        );
    }

    #[test]
    fn new_codes_are_announced_once_per_group() {
        let names = string_map(&[("A", "A"), ("B", "A"), ("D", "C")]);
        let announced = HashSet::from(["C".to_string()]);
        let collected = collect_new_codes(
            vec![
                new_code("A", &[]),
                new_code("X", &[]),
                new_code("B", &[]),
                new_code("D", &[]),
            ],
            &names,
            &announced,
        );

        assert_eq!(collected, vec![new_code("A", &["B"]), new_code("X", &[])]);
    }
}
