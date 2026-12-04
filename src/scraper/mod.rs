use std::sync::Arc;

use crate::global::Global;
use crate::util::sleep_until_aligned;

pub mod sources;
pub mod store;

#[tracing::instrument(name = "Scraper", skip_all)]
pub async fn run(global: Arc<Global>) -> anyhow::Result<()> {
    if !global.config.scraper.enabled {
        tracing::info!("scraper is disabled");
        // Park forever so tokio::select doesn't exit
        std::future::pending::<()>().await;
        return Ok(());
    }

    let interval_secs = global.config.scraper.interval_secs;
    tracing::info!(interval_secs, "starting scraper");

    loop {
        sleep_until_aligned(interval_secs).await;

        let (r1, r2, r3, r4, r5, r6) = tokio::join!(
            sources::genshin::scrape_and_store(&global),
            sources::starrail::scrape_and_store(&global),
            sources::zenless::scrape_and_store(&global),
            sources::themis::scrape_and_store(&global),
            sources::honkai::scrape_and_store(&global),
            sources::petitplanet::scrape_and_store(&global),
        );
        if let Err(e) = r1 {
            tracing::error!(error = %e, "genshin scraper failed");
        }
        if let Err(e) = r2 {
            tracing::error!(error = %e, "starrail scraper failed");
        }
        if let Err(e) = r3 {
            tracing::error!(error = %e, "zenless scraper failed");
        }
        if let Err(e) = r4 {
            tracing::error!(error = %e, "themis scraper failed");
        }
        if let Err(e) = r5 {
            tracing::error!(error = %e, "honkai scraper failed");
        }
        if let Err(e) = r6 {
            tracing::error!(error = %e, "petitplanet scraper failed");
        }
    }
}
