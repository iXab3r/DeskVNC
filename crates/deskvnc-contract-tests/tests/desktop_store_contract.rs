use remote_core::ProtocolKind;
use vnc_store::{MachineKey, Store};

#[test]
fn saved_profiles_keep_distinct_identities_at_the_same_endpoint() {
    let first = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "studio.local", 5900);
    let second = MachineKey::new(ProtocolKind::Vnc, Some("host-b"), "studio.local", 5900);
    let moved = MachineKey::new(ProtocolKind::Vnc, Some("host-a"), "new.local", 5901);
    let ad_hoc = MachineKey::new(ProtocolKind::Vnc, None, "studio.local", 5900);

    assert_eq!(first, moved);
    assert_ne!(first, second);
    assert_ne!(first, ad_hoc);
}

#[test]
fn ad_hoc_identity_normalizes_the_address_and_preserves_protocol_and_port() {
    let original = MachineKey::new(ProtocolKind::Vnc, None, "Studio.local", 5900);
    let alias = MachineKey::new(ProtocolKind::Vnc, Some(" "), " studio.local. ", 5900);
    let different_port = MachineKey::new(ProtocolKind::Vnc, None, "studio.local", 5901);
    let different_protocol = MachineKey::new(ProtocolKind::Rdp, None, "studio.local", 5900);

    assert_eq!(original, alias);
    assert_ne!(original, different_port);
    assert_ne!(original, different_protocol);
}

#[test]
fn desktop_upgrade_reads_installed_data_when_no_native_database_exists() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    let installed = root.path().join("installed");
    let previous = Store::open(Some(installed.clone())).unwrap();
    previous
        .adopt_endpoint_for(remote_core::ProtocolKind::Vnc, "test-host", 5900)
        .unwrap();

    let store = Store::open_desktop(native.clone(), installed.clone()).unwrap();
    assert_eq!(store.data_dir(), installed);
    assert_eq!(store.list_hosts().unwrap()[0].address, "test-host");
    assert!(!native.exists());
}

#[test]
fn desktop_upgrade_keeps_the_existing_native_store_when_both_exist() {
    let root = tempfile::tempdir().unwrap();
    let native = root.path().join("native");
    let installed = root.path().join("installed");
    let native_store = Store::open(Some(native.clone())).unwrap();
    native_store
        .adopt_endpoint_for(remote_core::ProtocolKind::Ssh, "native-host", 22)
        .unwrap();
    let previous = Store::open(Some(installed.clone())).unwrap();
    previous
        .adopt_endpoint_for(remote_core::ProtocolKind::Vnc, "installed-host", 5900)
        .unwrap();

    let store = Store::open_desktop(native.clone(), installed).unwrap();
    assert_eq!(store.data_dir(), native);
    let hosts = store.list_hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].address, "native-host");
    assert_eq!(previous.list_hosts().unwrap()[0].address, "installed-host");
}

#[test]
fn new_profiles_prefer_auto_and_saved_standard_survives_reopening() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(Some(root.path().to_owned())).unwrap();
    let mut profile = vnc_store::HostProfile::default();
    assert!(profile.apple_high_performance);
    let mut legacy = serde_json::to_value(&profile).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("appleHighPerformance")
        .unwrap();
    assert!(
        !serde_json::from_value::<vnc_store::HostProfile>(legacy)
            .unwrap()
            .apple_high_performance
    );
    profile.apple_high_performance = false;
    store.save_host(&profile).unwrap();
    drop(store);
    let reopened = Store::open(Some(root.path().to_owned())).unwrap();
    assert!(
        !reopened
            .get_host(&profile.id)
            .unwrap()
            .unwrap()
            .apple_high_performance
    );
}

#[test]
fn gamestream_quality_is_scoped_to_the_saved_profile() {
    use remote_core::options::{GameStreamCodec, GameStreamQuality, GameStreamResolution};
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(Some(root.path().to_owned())).unwrap();
    let quality = GameStreamQuality {
        codec: GameStreamCodec::H264,
        resolution: Some(GameStreamResolution::FullHd),
        bitrate_mbps: std::num::NonZeroU8::new(30),
    };
    let mut profile = vnc_store::HostProfile {
        protocol: "gamestream".into(),
        ..Default::default()
    };
    let mut second = profile.clone();
    second.id = "second-host".into();
    profile.gamestream_settings = Some(serde_json::to_string(&quality).unwrap());
    store.save_host(&profile).unwrap();
    store.save_host(&second).unwrap();
    drop(store);
    let reopened = Store::open(Some(root.path().to_owned())).unwrap();
    assert_eq!(
        reopened
            .get_host(&profile.id)
            .unwrap()
            .unwrap()
            .gamestream_quality()
            .unwrap(),
        Some(quality)
    );
    assert_eq!(
        reopened
            .get_host(&second.id)
            .unwrap()
            .unwrap()
            .gamestream_quality()
            .unwrap(),
        None
    );
}
