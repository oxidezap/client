//! Local sticker packs live beside their owning device. Read only the
//! names and archive keys until the user selects one pack.

use diesel::{
    prelude::*,
    sql_types::{BigInt, Binary, Integer, Nullable, Text},
};
use oxidezap_core::sticker_pack::SavedStickerPack;
use whatsapp_rust_sqlite_storage::SharedSqlite;

use super::{ChatStore, WriterMsg};
use crate::{ChatStoreError, Result, db_err, schema::saved_sticker_packs::dsl};

const MAX_PACKS: i64 = 128;
const MAX_BYTES: i64 = 128 * 1024 * 1024;

impl ChatStore {
    pub async fn save_sticker_pack(&self, pack: SavedStickerPack, archive: Vec<u8>) -> Result<()> {
        let (done, result) = tokio::sync::oneshot::channel();
        self.tx
            .send(WriterMsg::SaveStickerPack {
                pack,
                archive,
                done,
            })
            .map_err(|e| ChatStoreError::WriteBatchFailed(e.into()))?;
        result
            .await
            .map_err(|e| ChatStoreError::WriteBatchFailed(e.to_string()))?
    }

    pub async fn saved_sticker_packs(&self) -> Result<Vec<SavedStickerPack>> {
        let device = self.device_id;
        let rows = self
            .db
            .run(move |conn| {
                dsl::saved_sticker_packs
                    .filter(dsl::device_id.eq(device))
                    .select((dsl::hash, dsl::name, dsl::tray))
                    .order((dsl::name.asc(), dsl::hash.asc()))
                    .limit(MAX_PACKS)
                    .load::<(Vec<u8>, String, Option<String>)>(conn)
                    .map_err(db_err)
            })
            .await?;
        rows.into_iter()
            .map(|(hash, name, tray_icon_file_name)| {
                Ok(SavedStickerPack {
                    hash: hash
                        .try_into()
                        .map_err(|_| ChatStoreError::InvalidStickerPack)?,
                    name,
                    tray_icon_file_name,
                })
            })
            .collect()
    }

    pub async fn saved_sticker_pack(&self, hash: [u8; 32]) -> Result<Option<Vec<u8>>> {
        let device = self.device_id;
        Ok(self
            .db
            .run(move |conn| {
                dsl::saved_sticker_packs
                    .find((device, hash.as_slice()))
                    .select(dsl::archive)
                    .first(conn)
                    .optional()
                    .map_err(db_err)
            })
            .await?)
    }
}

pub(super) async fn save(
    db: &SharedSqlite,
    device: i32,
    pack: SavedStickerPack,
    archive: Vec<u8>,
) -> Result<()> {
    // The admission check and insert are one statement. Saving the same
    // archive twice succeeds even if the library has since filled up.
    let saved = db
        .run(move |conn| {
            if !pack.valid_for(&archive) {
                return Ok(None);
            }
            diesel::sql_query(
                "INSERT INTO saved_sticker_packs(device_id,hash,name,tray,archive)
            SELECT ?1,?2,?3,?4,?5 WHERE
                (SELECT COUNT(*) < ?6 AND COALESCE(SUM(length(archive)),0) + length(?5) <= ?7
                FROM saved_sticker_packs WHERE device_id=?1 AND hash<>?2)
            ON CONFLICT(device_id,hash) DO UPDATE SET name=excluded.name, tray=excluded.tray",
            )
            .bind::<Integer, _>(device)
            .bind::<Binary, _>(pack.hash.as_slice())
            .bind::<Text, _>(pack.name)
            .bind::<Nullable<Text>, _>(pack.tray_icon_file_name)
            .bind::<Binary, _>(archive)
            .bind::<BigInt, _>(MAX_PACKS)
            .bind::<BigInt, _>(MAX_BYTES)
            .execute(conn)
            .map(Some)
            .map_err(db_err)
        })
        .await?;
    match saved {
        None => Err(ChatStoreError::InvalidStickerPack),
        Some(0) => Err(ChatStoreError::StickerLibraryFull),
        Some(_) => Ok(()),
    }
}
