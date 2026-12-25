use std::collections::HashMap;

use mongodb::bson::doc;
use serde::{Deserialize, Serialize};

use crate::games::Game;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedemptionCode {
    pub code: String,
    pub active: bool,
    pub date: bson::DateTime,
    pub rewards: Vec<String>,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedemptionCodeResponse {
    pub code: String,
    pub variants: Vec<String>,
    pub rewards: Vec<String>,
}

impl RedemptionCode {
    pub fn collection(db: &mongodb::Database, game: Game) -> mongodb::Collection<Self> {
        db.collection(game.collection_name())
    }

    /// Fetch all active codes for a game.
    #[tracing::instrument(skip(db))]
    pub async fn find_active(db: &mongodb::Database, game: Game) -> anyhow::Result<Vec<Self>> {
        use futures::TryStreamExt;

        let collection = Self::collection(db, game);
        let codes = collection
            .find(doc! { "active": true })
            .await?
            .try_collect()
            .await?;

        Ok(codes)
    }

    #[tracing::instrument(skip(db))]
    pub async fn find_all(db: &mongodb::Database, game: Game) -> anyhow::Result<Vec<Self>> {
        use futures::TryStreamExt;

        let collection = Self::collection(db, game);
        let codes = collection.find(doc! {}).await?.try_collect().await?;

        Ok(codes)
    }

    #[allow(dead_code)]
    #[tracing::instrument(skip(db))]
    pub async fn exists(db: &mongodb::Database, game: Game, code: &str) -> anyhow::Result<bool> {
        let collection = Self::collection(db, game);
        let count = collection.count_documents(doc! { "code": code }).await?;

        Ok(count > 0)
    }

    #[tracing::instrument(skip(db))]
    pub async fn set_active(
        db: &mongodb::Database,
        game: Game,
        code: &str,
        active: bool,
    ) -> anyhow::Result<()> {
        let collection = Self::collection(db, game);
        collection
            .update_one(doc! { "code": code }, doc! { "$set": { "active": active } })
            .await?;

        Ok(())
    }
}

impl From<RedemptionCode> for RedemptionCodeResponse {
    fn from(code: RedemptionCode) -> Self {
        Self {
            code: code.code,
            variants: Vec::new(),
            rewards: code.rewards,
        }
    }
}

impl RedemptionCodeResponse {
    pub fn from_active(mut codes: Vec<RedemptionCode>) -> Vec<Self> {
        codes.sort_by_key(|c| c.date);

        let mut positions: HashMap<String, usize> = HashMap::new();
        let mut entries: Vec<Self> = Vec::new();

        for code in codes {
            if let Some(group) = &code.group {
                if let Some(&position) = positions.get(group) {
                    entries[position].variants.push(code.code);
                    continue;
                }
                positions.insert(group.clone(), entries.len());
            }
            entries.push(code.into());
        }

        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn code(name: &str, date: i64, group: Option<&str>) -> RedemptionCode {
        RedemptionCode {
            code: name.to_string(),
            active: true,
            date: bson::DateTime::from_millis(date),
            rewards: vec![format!("{name} reward")],
            source: "fandom".to_string(),
            group: group.map(ToOwned::to_owned),
        }
    }

    fn summary(entries: &[RedemptionCodeResponse]) -> Vec<(&str, Vec<&str>)> {
        entries
            .iter()
            .map(|e| {
                (
                    e.code.as_str(),
                    e.variants.iter().map(String::as_str).collect(),
                )
            })
            .collect()
    }

    #[test]
    fn active_groups_collapse_under_their_oldest_code() {
        let entries = RedemptionCodeResponse::from_active(vec![
            code("NEWER", 3, Some("MAIN")),
            code("MAIN", 1, Some("MAIN")),
            code("ALONE", 2, None),
            code("ALONETOO", 4, None),
        ]);

        assert_eq!(
            summary(&entries),
            vec![
                ("MAIN", vec!["NEWER"]),
                ("ALONE", vec![]),
                ("ALONETOO", vec![]),
            ]
        );
        assert_eq!(entries[0].rewards, vec!["MAIN reward"]);
    }

    #[test]
    fn next_code_takes_over_when_the_main_one_is_gone() {
        let entries = RedemptionCodeResponse::from_active(vec![
            code("SECOND", 2, Some("MAIN")),
            code("THIRD", 3, Some("MAIN")),
        ]);

        assert_eq!(summary(&entries), vec![("SECOND", vec!["THIRD"])]);
    }
}
