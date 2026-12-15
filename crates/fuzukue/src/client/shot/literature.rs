use anyhow::Result;
use gpui_kit::AsyncApp;

use super::Runner;

impl Runner {
    pub(super) async fn verify_literature(&self, cx: &mut AsyncApp) -> Result<()> {
        self.update(cx, |_, window, _| {
            window.resize(gpui_kit::size(gpui_kit::px(1440.), gpui_kit::px(960.)))
        })?;
        self.wait(cx, "Files startup", |view| !view.fetching && !view.tab_busy)
            .await?;
        self.click(cx, "title-main-menu")?;
        self.click(cx, "menu-file")?;
        self.click(cx, "open-files-main")?;
        self.wait_visible(cx, "files-main-root-0").await?;
        self.click(cx, "files-main-root-0")?;
        let index = "files-main-row-Lantern.fuzukue-literature.json";
        self.wait_visible(cx, index).await?;
        self.click(cx, index)?;
        self.key(cx, "enter")?;
        self.wait_visible(cx, "literature-search").await?;
        self.click(cx, "literature-search")?;
        self.paste_editor(cx, "巡回図書館")?;
        self.click(cx, "literature-conflict")?;
        self.click(cx, "literature-stale")?;
        self.wait_visible(cx, "literature-row-0").await?;
        self.click(cx, "literature-row-0")?;
        self.wait_visible(cx, "literature-claim-body").await?;
        self.wait_visible(cx, "literature-evidence-0-0-source")
            .await?;
        self.wait_visible(cx, "literature-evidence-1-0-source")
            .await?;
        self.capture(cx, "literature-compare.png")?;
        self.click(cx, "literature-evidence-0-0-original-0")?;
        self.wait_visible(cx, "files-right-preview-text").await?;
        self.capture(cx, "literature-original.png")?;
        self.click(cx, "files-right-preview-close")?;
        self.click(cx, "literature-search")?;
        self.key(cx, "ctrl-a")?;
        self.key(cx, "backspace")?;
        self.click(cx, "literature-gaps")?;
        self.wait_visible(cx, "literature-row-1").await?;
        self.click(cx, "literature-row-1")?;
        self.wait_visible(cx, "literature-claim-body").await?;
        self.capture(cx, "literature-gaps.png")?;
        self.click(cx, "literature-sources")?;
        self.wait_visible(cx, "literature-row-2").await?;
        self.click(cx, "literature-row-2")?;
        self.wait_visible(cx, "literature-detail-source").await?;
        self.click(cx, "literature-detail-source")?;
        self.wait_visible(cx, "files-right-preview-text").await?;
        self.click(cx, "files-right-preview-close")?;
        self.click(cx, "literature-records")?;
        self.wait_visible(cx, "literature-row-4").await?;
        self.click(cx, "literature-refresh")?;
        self.wait_visible(cx, "literature-row-4").await?;
        Ok(())
    }
}
