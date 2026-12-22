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
