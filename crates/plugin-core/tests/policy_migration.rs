use prismlink_plugin_core::{
    DeviceTrustStore, IncomingRemotePolicy, acl::import_desktop_dir, migrate_v02_config_dir,
};
use prismlink_protocol::IdentityKeypair;
use std::fs;

#[test]
fn schema_two_review_never_restores_revoked_or_implicit_unattended_access() {
    let dir = std::env::temp_dir().join(format!("pl-v2-{}", rand::random::<u64>()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("paired_devices.toml");
    let mut input = "schema_version = 2\n".to_string();
    let ids = std::array::from_fn::<_, 4, _>(|_| IdentityKeypair::generate().node_id());
    for (i, id) in ids.iter().enumerate() {
        let source = if i == 1 {
            "pairing_pin"
        } else {
            "migrated_v02_authorized_client"
        };
        let policy = if i == 2 { "deny" } else { "unattended" };
        input.push_str(&format!(
            r#"
[[devices]]
device_id="{id}"
display_name="legacy"
trust_source="{source}"
revoked={revoked}
[devices.acl]
incoming_remote_control="{policy}"
allow_notifications=true
allow_clipboard=true
allow_media_control=false
"#,
            revoked = i == 3
        ));
    }
    fs::write(&path, input).unwrap();
    let (_, mut store, _) = migrate_v02_config_dir(&dir).unwrap();
    for (i, id) in ids.iter().enumerate() {
        let record = store.get(id).unwrap();
        assert_eq!(record.revoked, i == 3);
        assert_eq!(record.acl.migration_review, i != 3);
        assert!(
            !record.acl.allow_clipboard
                && !record.acl.allow_notifications
                && !record.acl.allow_media_control
        );
        let expected = match i {
            1 => IncomingRemotePolicy::Unattended,
            2 => IncomingRemotePolicy::Deny,
            _ => IncomingRemotePolicy::Ask,
        };
        assert_eq!(record.acl.incoming_remote_control, expected);
    }
    let reviewed = &mut store.get_mut(&ids[0]).unwrap().acl;
    reviewed.allow_clipboard = true;
    reviewed.migration_review = false;
    reviewed
        .rules
        .insert("clipboard.receive.image".into(), false);
    store.save_to_path(&path).unwrap();
    let (_, again, _) = migrate_v02_config_dir(&dir).unwrap();
    assert_eq!(store.list(), again.list());
    assert!(
        again
            .get(&ids[0])
            .unwrap()
            .acl
            .permits("clipboard.send.image")
    );
    assert!(
        !again
            .get(&ids[0])
            .unwrap()
            .acl
            .permits("clipboard.receive.image")
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn desktop_import_keeps_existing_role_keys_and_never_reimports_removed_peers() {
    let base = std::env::temp_dir().join(format!("pl-import-{}", rand::random::<u64>()));
    let (old, host, client) = (base.join("peer"), base.join("host"), base.join("client"));
    let (original, _, _) = migrate_v02_config_dir(&old).unwrap();
    fs::create_dir_all(&client).unwrap();
    fs::create_dir_all(&host).unwrap();
    let old_host = IdentityKeypair::generate();
    fs::write(host.join("host_identity.key"), old_host.seed_bytes()).unwrap();
    let peer = IdentityKeypair::generate().node_id();
    fs::write(
        client.join("known_hosts.toml"),
        format!(
            r#"
[[hosts]]
host_id="{peer}"
display_name="Legacy Host"
platform_os="linux"
last_lan_tcp="192.168.1.2:48989"
[[hosts.known_endpoints]]
ip="192.168.1.3"
tcp_port=48989
"#
        ),
    )
    .unwrap();
    import_desktop_dir(&old, &host, &client).unwrap();
    assert_eq!(
        fs::read(host.join("host_identity.key")).unwrap(),
        old_host.seed_bytes()
    );
    assert_eq!(
        fs::read(host.join("device_identity.key")).unwrap(),
        original.seed_bytes()
    );
    let path = host.join("paired_devices.toml");
    let mut store = DeviceTrustStore::load_from_path(&path).unwrap();
    assert_eq!(
        store.get(&peer).unwrap().addresses,
        ["192.168.1.2", "192.168.1.3"]
    );
    store.revoke(&peer).unwrap();
    store.save_to_path(&path).unwrap();
    import_desktop_dir(&old, &host, &client).unwrap();
    assert!(
        DeviceTrustStore::load_from_path(&path)
            .unwrap()
            .get(&peer)
            .unwrap()
            .revoked
    );
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn migrated_known_host_cannot_authenticate_collaboration_without_pin_and_revocation_purges_legacy_store()
 {
    let dir = std::env::temp_dir().join(format!("pl-known-auth-{}", rand::random::<u64>()));
    fs::create_dir_all(&dir).unwrap();
    let peer = IdentityKeypair::generate();
    let other = IdentityKeypair::generate();
    fs::write(
        dir.join("known_hosts.toml"),
        format!(
            "[[hosts]]\nhost_id = \"{}\"\ndisplay_name = \"Old Host\"\n",
            peer.node_id()
        ),
    )
    .unwrap();
    let (_, store, _) = migrate_v02_config_dir(&dir).unwrap();
    assert!(
        !store.is_trusted_for_collaboration(&peer.node_id(), &peer.public_key_bytes()),
        "migrated_v02_known_host must require explicit PIN before collaboration auth"
    );

    let auth_path = dir.join("authorized_clients.toml");
    fs::write(
        &auth_path,
        format!(
            "[[clients]]\nclient_id = \"{}\"\nskip_approval = true\nallow_auto_unlock = true\n\n[[clients]]\nclient_id = \"{}\"\nskip_approval = false\n",
            peer.node_id(),
            other.node_id()
        ),
    )
    .unwrap();
    assert!(
        prismlink_plugin_core::acl::purge_legacy_authorized_client(&dir, &peer.node_id()).unwrap()
    );
    let remaining = fs::read_to_string(&auth_path).unwrap();
    assert!(!remaining.contains(&peer.node_id().to_string()));
    assert!(remaining.contains(&other.node_id().to_string()));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn schema_three_to_four_never_widens_prior_denials_and_preserves_backup_and_revocation_gen() {
    let id_off = IdentityKeypair::generate().node_id();
    let id_review = IdentityKeypair::generate().node_id();
    let id_blocked = IdentityKeypair::generate().node_id();
    let id_remote_off = IdentityKeypair::generate().node_id();
    let id_send_off = IdentityKeypair::generate().node_id();
    let id_revoked = IdentityKeypair::generate().node_id();
    let id_omitted = IdentityKeypair::generate().node_id();
    let id_explicit_grant = IdentityKeypair::generate().node_id();
    let raw = format!(
        r#"
schema_version = 3
revocation_generation = 7

[[devices]]
device_id = "{id_off}"
ed25519_pubkey_hex = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
display_name = "Workstation"
platform_os = "linux"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
addresses = ["192.168.1.10"]
tcp_port = 0
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = false
allow_file_share = true

[[devices]]
device_id = "{id_review}"
ed25519_pubkey_hex = "abababababababababababababababababababababababababababababababab"
display_name = "PendingReview"
platform_os = "linux"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = false
migration_review = true

[[devices]]
device_id = "{id_blocked}"
ed25519_pubkey_hex = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
display_name = "Guest"
platform_os = "android"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
addresses = ["192.168.1.11"]
tcp_port = 48990
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = false
[devices.acl.rules]
"block.clipboard" = true

[[devices]]
device_id = "{id_remote_off}"
ed25519_pubkey_hex = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"
display_name = "StrictRemote"
platform_os = "linux"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = true
allow_file_share = true
[devices.acl.rules]
"remote.clipboard" = false
"remote.files" = false
"remote.gamepad" = false
"remote.power" = false

[[devices]]
device_id = "{id_send_off}"
ed25519_pubkey_hex = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
display_name = "OneWayClip"
platform_os = "android"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = true
[devices.acl.rules]
"clipboard.send.text" = false

[[devices]]
device_id = "{id_revoked}"
ed25519_pubkey_hex = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee"
display_name = "Revoked"
platform_os = "android"
paired_at_unix = 100
last_seen_unix = 200
revoked = true
trust_source = "pairing_pin"
[devices.acl]
incoming_remote_control = "deny"
allow_clipboard = false

[[devices]]
device_id = "{id_omitted}"
ed25519_pubkey_hex = "1212121212121212121212121212121212121212121212121212121212121212"
display_name = "OmittedClip"
platform_os = "linux"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"

[[devices]]
device_id = "{id_explicit_grant}"
ed25519_pubkey_hex = "3434343434343434343434343434343434343434343434343434343434343434"
display_name = "GrantedGamepad"
platform_os = "linux"
paired_at_unix = 100
last_seen_unix = 200
revoked = false
trust_source = "pairing_pin"
[devices.acl]
incoming_remote_control = "ask"
allow_clipboard = true
allow_file_share = true
[devices.acl.rules]
"remote.gamepad" = true
"remote.files" = true
"clipboard.send.image" = false
"#
    );

    let dir = std::env::temp_dir().join(format!("pl-v3-v4-{}", rand::random::<u64>()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("paired_devices.toml");
    fs::write(&path, &raw).unwrap();

    let (_, mut store, _) = migrate_v02_config_dir(&dir).unwrap();
    assert_eq!(store.revocation_generation(), 7);
    let backup = dir.join("paired_devices.toml.v3.bak");
    assert!(backup.is_file(), "migration must write a v3 backup file");
    assert_eq!(fs::read_to_string(&backup).unwrap(), raw);

    // 1. Ambiguous v3 `allow_clipboard = false` must stay false and enter migration_review,
    //    and absent v3 `remote.*` keys (default-off in v3) must NOT be widened to true.
    let rec_off = store.get(&id_off).unwrap();
    assert_eq!(rec_off.tcp_port, 48990);
    assert!(!rec_off.acl.allow_clipboard);
    assert!(rec_off.acl.migration_review);
    assert!(!rec_off.acl.permits("clipboard.send.text"));
    assert!(!rec_off.acl.permits("remote.clipboard"));
    assert!(!rec_off.acl.permits("remote.files"));
    assert!(!rec_off.acl.permits("remote.gamepad"));
    assert!(!rec_off.acl.permits("remote.power"));

    // 1b. v3 record omitting `[devices.acl]` / `allow_clipboard` must fail closed (false + review).
    let rec_omitted = store.get(&id_omitted).unwrap();
    assert!(!rec_omitted.acl.allow_clipboard);
    assert!(rec_omitted.acl.migration_review);
    assert!(!rec_omitted.acl.permits("remote.power"));
    assert!(!rec_omitted.acl.permits("remote.gamepad"));

    // 1c. Explicit v3 `remote.gamepad = true` / `remote.files = true` are preserved while
    //     ungranted `remote.power` stays denied, and `clipboard.send.image = false` denies remote clipboard.
    let rec_grant = store.get(&id_explicit_grant).unwrap();
    assert!(rec_grant.acl.permits("remote.gamepad"));
    assert!(rec_grant.acl.permits("remote.files"));
    assert!(!rec_grant.acl.permits("remote.power"));
    assert!(!rec_grant.acl.allows_outgoing_remote_clipboard());
    assert!(!rec_grant.acl.permits("remote.clipboard"));

    // 1d. Partial v4 record omitting `allow_clipboard` also fails closed.
    let partial_v4 = format!(
        "schema_version = 4\n[[devices]]\ndevice_id = \"{id_omitted}\"\ndisplay_name = \"PartialV4\"\n[devices.acl]\nincoming_remote_control = \"ask\"\n"
    );
    let partial_store = DeviceTrustStore::from_toml_str(&partial_v4).unwrap();
    let rec_partial = partial_store.get(&id_omitted).unwrap();
    assert!(!rec_partial.acl.allow_clipboard);
    assert!(rec_partial.acl.migration_review);

    // 2. Existing migration_review record stays false and under review.
    let rec_review = store.get(&id_review).unwrap();
    assert!(!rec_review.acl.allow_clipboard);
    assert!(rec_review.acl.migration_review);
    assert!(!rec_review.acl.permits("clipboard.send.text"));

    // 3. Explicit block.clipboard stays denied without widening.
    let rec_blocked = store.get(&id_blocked).unwrap();
    assert!(!rec_blocked.acl.allow_clipboard);
    assert!(!rec_blocked.acl.permits("clipboard.send.text"));
    assert!(!rec_blocked.acl.permits("remote.clipboard"));

    // 4. All four explicit `remote.* = false` rules remain enforced even when daily sharing is on.
    let rec_remote_off = store.get(&id_remote_off).unwrap();
    assert!(rec_remote_off.acl.allow_clipboard);
    assert!(rec_remote_off.acl.permits("clipboard.send.text"));
    assert!(!rec_remote_off.acl.permits("remote.clipboard"));
    assert!(!rec_remote_off.acl.permits("remote.files"));
    assert!(!rec_remote_off.acl.permits("remote.gamepad"));
    assert!(!rec_remote_off.acl.permits("remote.power"));
    assert!(!rec_remote_off.acl.allows_outgoing_remote_clipboard());
    assert!(!rec_remote_off.acl.allows_outgoing_remote_files());

    // 5. Directional `clipboard.send.text = false` blocks daily text send AND coarse remote.clipboard.
    let rec_send_off = store.get(&id_send_off).unwrap();
    assert!(!rec_send_off.acl.permits("clipboard.send.text"));
    assert!(rec_send_off.acl.permits("clipboard.receive.text"));
    assert!(!rec_send_off.acl.permits("remote.clipboard"));

    // 6. Revoked peer stays revoked and denied.
    let rec_revoked = store.get(&id_revoked).unwrap();
    assert!(rec_revoked.revoked);
    assert!(!rec_revoked.acl.allow_clipboard);

    // 7. New v4 peer defaults keep unified clipboard default-on + remote inheritance.
    let fresh = prismlink_plugin_core::PerPeerAcl::default();
    assert!(fresh.allow_clipboard);
    assert!(fresh.permits("remote.input"));
    assert!(fresh.permits("remote.gamepad"));
    assert!(fresh.permits("remote.clipboard"));
    assert!(fresh.permits("remote.files"));
    assert!(fresh.permits("remote.power"));

    // 8. Custom alias, multi-address merge & idempotent reload across consecutive save/load cycles.
    let renamed = store
        .set_custom_alias(&id_off, Some("  My Lab PC \n".into()))
        .unwrap();
    assert_eq!(renamed.custom_alias.as_deref(), Some("My Lab PC"));
    assert_eq!(renamed.effective_name(), "My Lab PC");

    let rec_mut = store.get_mut(&id_off).unwrap();
    rec_mut.merge_address("100.88.1.5".parse().unwrap());
    assert_eq!(rec_mut.addresses, vec!["100.88.1.5", "192.168.1.10"]);
    rec_mut.merge_address("192.168.1.10".parse().unwrap());
    assert_eq!(rec_mut.addresses, vec!["192.168.1.10", "100.88.1.5"]);

    store.save_to_path(&path).unwrap();
    let serialized1 = fs::read_to_string(&path).unwrap();
    assert!(serialized1.contains("schema_version = 4"));
    let reloaded1 = DeviceTrustStore::load_from_path(&path).unwrap();
    reloaded1.save_to_path(&path).unwrap();
    let serialized2 = fs::read_to_string(&path).unwrap();
    assert_eq!(serialized1, serialized2, "v4 save/load must be idempotent");
    assert_eq!(reloaded1.revocation_generation(), 7);
    assert_eq!(
        reloaded1.get(&id_off).unwrap().effective_name(),
        "My Lab PC"
    );
    fs::remove_dir_all(dir).unwrap();
}
