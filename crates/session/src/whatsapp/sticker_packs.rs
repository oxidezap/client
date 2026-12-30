use oxidezap_core::sticker_pack::{MAX_STICKER_BYTES, SavedStickerPack};

use super::{Task, WhatsAppClient};

// Reserve before reading the staged ZIP or allocating a SQLite result.
// Each request can otherwise hold a full archive while the writer drains.
static ARCHIVE_IO: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub(super) fn download_limit(media: &oxidezap_core::DownloadableMedia) -> Option<u64> {
    use whatsapp_rust::download::MediaType;
    match media.download_type {
        MediaType::StickerPack => Some(oxidezap_core::sticker_pack::MAX_ARCHIVE_BYTES as u64),
        MediaType::StickerPackThumbnail => Some(MAX_STICKER_BYTES as u64),
        _ => None,
    }
}

async fn staged(
    take: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
) -> Result<Vec<u8>, String> {
    crate::exec::unblock(take)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "no sticker data staged for this account".into())
}

impl WhatsAppClient {
    pub fn send_sticker_bytes(
        &self,
        chat_jid: String,
        take: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = super::groups::parse_participant(&chat_jid)?;
            let live = session.lock().await.clone().ok_or("no session yet")?;
            let bytes = staged(take).await?;
            if bytes.is_empty() || bytes.len() > MAX_STICKER_BYTES {
                return Err("invalid sticker size".into());
            }
            live.send_sticker_payload(&chat, bytes, None)
                .await
                .map(|_| ())
        })
    }

    pub fn save_sticker_pack(
        &self,
        pack: SavedStickerPack,
        take: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let _slot = ARCHIVE_IO.acquire().await.map_err(|e| e.to_string())?;
            let live = session.lock().await.clone().ok_or("no session yet")?;
            let bytes = staged(take).await?;
            live.chat_store
                .save_sticker_pack(pack, bytes)
                .await
                .map_err(|e| e.to_string())
        })
    }

    pub fn saved_sticker_packs(&self) -> Task<Result<Vec<SavedStickerPack>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let live = session.lock().await.clone().ok_or("no session yet")?;
            live.chat_store
                .saved_sticker_packs()
                .await
                .map_err(|e| e.to_string())
        })
    }

    pub fn saved_sticker_pack(&self, hash: [u8; 32]) -> Task<Result<Vec<u8>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let _slot = ARCHIVE_IO.acquire().await.map_err(|e| e.to_string())?;
            let live = session.lock().await.clone().ok_or("no session yet")?;
            live.chat_store
                .saved_sticker_pack(hash)
                .await
                .map_err(|e| e.to_string())?
                .ok_or_else(|| "this sticker pack is no longer saved".into())
        })
    }
}
