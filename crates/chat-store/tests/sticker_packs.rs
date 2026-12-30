mod common;

use common::*;
use oxidezap_core::sticker_pack::{SavedStickerPack, archive_hash};
use wacore::sticker_pack::{StickerInput, create_sticker_pack_zip};

#[tokio::test]
async fn saved_packs_survive_reopening_and_follow_account_reset() {
    let (db, first) = test_store().await;
    let other = db.database().create_device().await.unwrap();
    let second = ChatStore::new_prepared(&other).await.unwrap();
    let webp = b"RIFF\x0c\0\0\0WEBPVP8L\0\0\0\0";
    let zip = create_sticker_pack_zip("test", &[StickerInput::new(webp)], webp).unwrap();
    let pack = SavedStickerPack {
        name: "Local".into(),
        hash: archive_hash(&zip.zip_bytes),
        tray_icon_file_name: Some(zip.tray_icon_file_name),
    };
    assert!(
        first
            .save_sticker_pack(pack.clone(), vec![1, 2])
            .await
            .is_err()
    );
    for _ in 0..2 {
        first
            .save_sticker_pack(pack.clone(), zip.zip_bytes.clone())
            .await
            .unwrap();
    }
    assert!(second.saved_sticker_packs().await.unwrap().is_empty());
    assert_eq!(second.saved_sticker_pack(pack.hash).await.unwrap(), None);
    second
        .save_sticker_pack(pack.clone(), zip.zip_bytes.clone())
        .await
        .unwrap();
    drop(first);
    let reloaded = ChatStore::new_prepared(&db).await.unwrap();
    assert_eq!(
        reloaded.saved_sticker_packs().await.unwrap(),
        std::slice::from_ref(&pack)
    );
    assert_eq!(
        reloaded.saved_sticker_pack(pack.hash).await.unwrap(),
        Some(zip.zip_bytes)
    );
    db.database().reset_device(db.device_id()).await.unwrap();
    assert!(reloaded.saved_sticker_packs().await.unwrap().is_empty());
    assert_eq!(second.saved_sticker_packs().await.unwrap(), [pack]);
}
