//! Isolated wiremock tests for all 6 streaming provider adapters.

use std::sync::Arc;

use radio_core::crypto::{load_credentials, InMemorySecretStore};
use radio_core::db::Database;
use radio_core::error::ProviderError;
use radio_core::models::{AuthPayload, ProviderId, StreamPayload};
use radio_core::providers::apple::AppleMusicProvider;
use radio_core::providers::soundcloud::SoundCloudProvider;
use radio_core::providers::spotify::SpotifyProvider;
use radio_core::providers::vk::VkMusicProvider;
use radio_core::providers::yandex::YandexMusicProvider;
use radio_core::providers::ytmusic::YtMusicProvider;
use radio_core::providers::{
    connect_provider, disconnect_provider, list_accounts_decrypted, MusicProvider, ProviderRegistry,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn spotify_auth_search_stream_and_rate_limit() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider = SpotifyProvider::with_base_urls(
        Arc::clone(&secrets) as Arc<dyn radio_core::crypto::SecretStore>,
        server.uri(),
        server.uri(),
    );
    let provider = provider.expect("create spotify provider");

    Mock::given(method("GET"))
        .and(path("/v1/me"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/spotify_profile.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/v1/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/spotify_search_tracks.json")),
        )
        .mount(&server)
        .await;

    let auth = AuthPayload::Token {
        access_token: "sp-secret-token".to_owned(),
        refresh_token: Some("sp-refresh".to_owned()),
    };
    let auth_debug = format!("{auth:?}");
    assert!(!auth_debug.contains("sp-secret-token"));
    assert!(auth_debug.contains("[REDACTED]"));

    let profile = provider.authenticate(auth).await.expect("auth succeeds");
    assert_eq!(profile.display_name.as_deref(), Some("Space Traveler"));

    let tracks = provider.search_tracks("Muse", 10).await.expect("search");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].isrc.as_deref(), Some("GBAHT0600083"));

    Mock::given(method("GET"))
        .and(path("/v1/tracks/sp-track-1"))
        .respond_with(ResponseTemplate::new(429).insert_header("Retry-After", "12"))
        .mount(&server)
        .await;

    let err = provider
        .get_stream("sp-track-1")
        .await
        .expect_err("429 should map to RateLimited");
    assert!(matches!(
        err,
        ProviderError::RateLimited {
            provider: ProviderId::Spotify,
            retry_after_secs: Some(12),
        }
    ));
}

#[tokio::test]
async fn apple_auth_search_and_web_playback() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider =
        AppleMusicProvider::with_base_url(secrets, server.uri()).expect("create apple provider");

    Mock::given(method("GET"))
        .and(path("/v1/me/storefront"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/apple_storefront.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/v1/catalog/us/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/apple_search_tracks.json")),
        )
        .mount(&server)
        .await;

    let profile = provider
        .authenticate(AuthPayload::Token {
            access_token: "apple-user-token".to_owned(),
            refresh_token: Some("apple-dev-jwt".to_owned()),
        })
        .await
        .expect("apple auth");
    assert_eq!(profile.external_user_id, "us");

    let tracks = provider
        .search_tracks("Starlight", 5)
        .await
        .expect("search");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].isrc.as_deref(), Some("GBAHT0600084"));

    let stream = provider.get_stream("am-song-1").await.expect("stream");
    assert!(matches!(
        stream,
        StreamPayload::WebPlayback {
            provider: ProviderId::Apple,
            ..
        }
    ));
    let stream_debug = format!("{stream:?}");
    assert!(!stream_debug.contains("apple-user-token"));
}

#[tokio::test]
async fn ytmusic_auth_search_and_direct_stream() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider =
        YtMusicProvider::with_base_url(secrets, server.uri()).expect("create ytmusic provider");

    Mock::given(method("POST"))
        .and(path("/youtubei/v1/account/account_menu"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/youtubei/v1/search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/ytmusic_search.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("POST"))
        .and(path("/youtubei/v1/player"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/ytmusic_player.json")),
        )
        .mount(&server)
        .await;

    provider
        .authenticate(AuthPayload::Token {
            access_token: "ytm-token".to_owned(),
            refresh_token: None,
        })
        .await
        .expect("ytm auth");

    let tracks = provider.search_tracks("Orbital", 5).await.expect("search");
    assert_eq!(tracks[0].title, "Orbital Drift");

    let stream = provider.get_stream("ytm-vid-1").await.expect("stream");
    match stream {
        StreamPayload::DirectUrl {
            format,
            bitrate_kbps,
            ..
        } => {
            assert_eq!(format, "opus");
            assert_eq!(bitrate_kbps, 160);
        }
        other => panic!("expected DirectUrl, got {other:?}"),
    }
}

#[tokio::test]
async fn yandex_connect_disconnect_and_best_stream() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let db = Database::connect_in_memory().await.expect("db init");

    Mock::given(method("GET"))
        .and(path("/account/status"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/yandex_account.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(include_str!("fixtures/yandex_search.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/tracks/424242/download-info"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/yandex_download_info.json")),
        )
        .mount(&server)
        .await;

    let adapter = Arc::new(
        YandexMusicProvider::with_base_url(
            Arc::clone(&secrets) as Arc<dyn radio_core::crypto::SecretStore>,
            server.uri(),
        )
        .expect("yandex adapter"),
    );

    let mut registry = ProviderRegistry::new();
    registry.register(Arc::clone(&adapter) as Arc<dyn MusicProvider>);

    let account = connect_provider(
        &db,
        secrets.as_ref(),
        &registry,
        ProviderId::Yandex,
        AuthPayload::Token {
            access_token: "ym-oauth-secret".to_owned(),
            refresh_token: None,
        },
    )
    .await
    .expect("connect provider");
    assert_eq!(account.display_name.as_deref(), Some("Космонавт"));

    // Raw SQLite row must never contain plaintext display_name.
    let raw_accounts = db.list_accounts().await.expect("raw list");
    assert_eq!(raw_accounts.len(), 1);
    let raw_name = raw_accounts[0].display_name.as_deref().unwrap_or("");
    assert!(raw_name.starts_with("enc:v1:"));
    assert!(!raw_name.contains("Космонавт"));

    let decrypted_accounts = list_accounts_decrypted(&db, secrets.as_ref())
        .await
        .expect("decrypted list");
    assert_eq!(
        decrypted_accounts[0].display_name.as_deref(),
        Some("Космонавт")
    );
    assert!(load_credentials(secrets.as_ref(), ProviderId::Yandex)
        .await
        .expect("load")
        .is_some());

    let tracks = adapter.search_tracks("Трава", 5).await.expect("search");
    assert_eq!(tracks[0].title, "Трава у дома");

    let stream = adapter.get_stream("424242").await.expect("get_stream");
    match stream {
        StreamPayload::DirectUrl {
            format,
            bitrate_kbps,
            ..
        } => {
            assert_eq!(format, "flac");
            assert_eq!(bitrate_kbps, 960);
        }
        other => panic!("expected DirectUrl, got {other:?}"),
    }

    disconnect_provider(&db, secrets.as_ref(), ProviderId::Yandex)
        .await
        .expect("disconnect");
    assert!(load_credentials(secrets.as_ref(), ProviderId::Yandex)
        .await
        .expect("load after disconnect")
        .is_none());
    assert!(db.list_accounts().await.expect("accounts").is_empty());
}

#[tokio::test]
async fn vk_auth_search_and_401_error() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider =
        VkMusicProvider::with_base_url(secrets, server.uri()).expect("create vk provider");

    Mock::given(method("GET"))
        .and(path("/users.get"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(include_str!("fixtures/vk_users_get.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/audio.search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/vk_audio_search.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/audio.getById"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let profile = provider
        .authenticate(AuthPayload::Token {
            access_token: "vk-token".to_owned(),
            refresh_token: None,
        })
        .await
        .expect("vk auth");
    assert_eq!(profile.display_name.as_deref(), Some("Юрий Гагарин"));

    let tracks = provider.search_tracks("Алиса", 5).await.expect("vk search");
    assert_eq!(tracks[0].external_id, "777_888");

    let err = provider
        .get_stream("777_888")
        .await
        .expect_err("401 maps to AuthExpired");
    assert!(matches!(
        err,
        ProviderError::AuthExpired {
            provider: ProviderId::Vk
        }
    ));
}

#[tokio::test]
async fn vk_web_session_auth_and_audio_search() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider = VkMusicProvider::with_base_url(secrets, server.uri()).expect("vk web");

    let html = r#"
    <div class="audio_item" data-audio="[888,777,&quot;&quot;,&quot;Трасса Е-95&quot;,&quot;Алиса&quot;,215]"></div>
    "#;
    Mock::given(method("GET"))
        .and(path("/audio"))
        .respond_with(ResponseTemplate::new(200).set_body_string(html))
        .mount(&server)
        .await;

    let headers =
        std::collections::HashMap::from([("Cookie".to_owned(), "remixsid=abc123".to_owned())]);
    let profile = provider
        .authenticate(AuthPayload::SessionHeaders { headers })
        .await
        .expect("vk web session auth");
    assert_eq!(profile.external_user_id, "vk-web");

    let tracks = provider
        .search_tracks("Алиса", 5)
        .await
        .expect("vk web search");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].title, "Трасса Е-95");
    assert_eq!(tracks[0].artist_names, "Алиса");
}

#[tokio::test]
async fn vk_web_token_exchange_and_api_search() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider = VkMusicProvider::with_base_url(secrets, server.uri()).expect("vk web token");

    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(200).set_body_string(
            r#"{"type":"okay","data":{"access_token":"web-tok-1","user_id":777}}"#,
        ))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/users.get"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(include_str!("fixtures/vk_users_get.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/audio.search"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/vk_audio_search.json")),
        )
        .mount(&server)
        .await;

    let headers =
        std::collections::HashMap::from([("Cookie".to_owned(), "remixsid=abc123".to_owned())]);
    let profile = provider
        .authenticate(AuthPayload::SessionHeaders { headers })
        .await
        .expect("vk web_token auth");
    assert_eq!(profile.display_name.as_deref(), Some("Юрий Гагарин"));

    let tracks = provider
        .search_tracks("Алиса", 5)
        .await
        .expect("vk web_token search");
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].title, "Трасса Е-95");
}

#[tokio::test]
async fn soundcloud_auth_search_and_transcoding_stream() {
    let server = MockServer::start().await;
    let secrets = Arc::new(InMemorySecretStore::new());
    let provider =
        SoundCloudProvider::with_base_url(secrets, server.uri()).expect("create sc provider");

    Mock::given(method("GET"))
        .and(path("/me"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(include_str!("fixtures/soundcloud_me.json")),
        )
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/search/tracks"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(include_str!("fixtures/soundcloud_search.json")),
        )
        .mount(&server)
        .await;

    let track_body =
        include_str!("fixtures/soundcloud_track.json").replace("{{MOCK_URL}}", &server.uri());
    Mock::given(method("GET"))
        .and(path("/tracks/999"))
        .respond_with(ResponseTemplate::new(200).set_body_string(track_body))
        .mount(&server)
        .await;

    Mock::given(method("GET"))
        .and(path("/stream/sc-999"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string(r#"{"url":"https://cf-media.example.com/999.mp3"}"#),
        )
        .mount(&server)
        .await;

    let profile = provider
        .authenticate(AuthPayload::Token {
            access_token: "sc-token".to_owned(),
            refresh_token: None,
        })
        .await
        .expect("sc auth");
    assert_eq!(profile.display_name.as_deref(), Some("NebulaDJ"));

    let tracks = provider
        .search_tracks("Deep Space", 5)
        .await
        .expect("sc search");
    assert_eq!(tracks[0].title, "Deep Space Ambient");

    let stream = provider.get_stream("999").await.expect("sc stream");
    match stream {
        StreamPayload::DirectUrl { url, format, .. } => {
            assert_eq!(url, "https://cf-media.example.com/999.mp3");
            assert_eq!(format, "mp3");
        }
        other => panic!("expected DirectUrl, got {other:?}"),
    }
}
