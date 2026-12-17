//! Reacquire the default route and current grant independently of the coordinate.
use super::*;
use crate::source_reference::selection_context::{check_binding, project};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use fuzukue_server_protocol::{source_reference::SourceReference, FILE_CHUNK_BYTES};

impl Server {
    pub(super) async fn post_selection(
        &self,
        thread: String,
        request: String,
        text: String,
        ids: Vec<String>,
        reference: SourceReference,
        access: &Access<'_>,
    ) -> Result<Response> {
        anyhow::ensure!(
            valid_request_id(&request)
                && request.len() <= 128
                && !request.contains(':')
                && !text.trim().is_empty()
                && ids.len() <= fuzukue_server_protocol::MAX_MESSAGE_ATTACHMENTS
                && ids.iter().collect::<HashSet<_>>().len() == ids.len()
                && reference.excerpt().is_none()
        );
        if let Some(admission) = self
            .store
            .selection_receipt(&thread, &request, &text, &ids, &reference)?
        {
            return Ok(admission_response(thread, request, admission));
        }
        let route = self.settings.workspace(None)?;
        let id = reference.source().to_owned();
        let (locator, _) = self
            .document_route(&id)
            .map_err(|_| anyhow::anyhow!("Unavailable document"))?;
        anyhow::ensure!(locator.toryo_id == route.host && locator.root_id == route.project_workspace);
        let limit = check_binding(&id, &locator, &reference)?;
        let revision = reference.revision().as_str();
        let mut stream = match route.selection_stream(&locator.relative_path, revision).await {
            Err(err) if err.is::<crate::bridge::MissingCapability>() => {
                return Ok(error(
                    "unsupported_capability",
                    "Selection requires an updated project host",
                ))
            }
            result => result?,
        };
        let mut bytes = Vec::new();
        let mut size = None;
        loop {
            let chunk = stream.next_file_chunk().await?;
            anyhow::ensure!(
                chunk.size > 0
                    && chunk.size <= limit as u64
                    && chunk.revision == revision
                    && chunk.offset == bytes.len() as u64
                    && *size.get_or_insert(chunk.size) == chunk.size
            );
            let n = (chunk.size as usize - bytes.len()).min(FILE_CHUNK_BYTES);
            anyhow::ensure!(chunk.data.len() == n.div_ceil(3) * 4);
            let block = STANDARD.decode(chunk.data)?;
            anyhow::ensure!(block.len() == n);
            bytes.extend_from_slice(&block);
            if bytes.len() == chunk.size as usize {
                break;
            }
        }
        let target = tokio::task::spawn_blocking(move || project(reference, bytes)).await??;
        access.check()?;
        let _paths = self.document_paths.read().await;
        anyhow::ensure!(self
            .document_route(&id)
            .ok()
            .is_some_and(|(now, _)| now == locator));
        let admission = self
            .store
            .admit_selection(&thread, &request, &text, &ids, &target)?;
        Ok(admission_response(thread, request, admission))
    }
}
