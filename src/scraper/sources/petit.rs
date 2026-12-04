use std::sync::Arc;

use crate::games::Game;
use crate::global::Global;
use crate::scraper::store::{StoreOptions, store_codes};

use super::crimson_witch;

const CRIMSON_WITCH_URL: &str = "https://www.crimsonwitch.com/codes/Petit_Planet";

#[tracing::instrument(name = "petit", skip_all)]
pub async fn scrape_and_store(global: &Arc<Global>) -> anyhow::Result<()> {
    let result = crimson_witch::scrape(&global.http_client, CRIMSON_WITCH_URL).await;

    // No known redemption endpoint, so codes can't be validated; Crimson Witch
    // already drops expired codes, and sync_active retires codes it stops listing.
    store_codes(
        global,
        Game::Petit,
        vec![("crimson_witch", result)],
        StoreOptions {
            uppercase: true,
            validate: false,
            sync_active: true,
        },
    )
    .await
}
