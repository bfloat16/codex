use pretty_assertions::assert_eq;
use windows::Win32::Foundation::S_FALSE;
use windows::Win32::NetworkManagement::WindowsFirewall::NET_FW_MODIFY_STATE_GP_OVERRIDE;

use super::*;

#[test]
fn configured_remote_address_literals_are_accepted_by_firewall_com() {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    assert!(hr.is_ok(), "CoInitializeEx failed: {hr:?}");

    let candidates = [
        LOOPBACK_REMOTE_ADDRESSES,
        NON_LOOPBACK_REMOTE_ADDRESSES,
        "*",
    ];
    let results = candidates.map(|remote_addresses| unsafe {
        let rule: windows::core::Result<INetFwRule3> =
            CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER);
        rule.and_then(|rule| {
            rule.SetRemoteAddresses(&BSTR::from(remote_addresses))?;
            rule.RemoteAddresses()
        })
        .map(|stored| stored.to_string())
    });

    unsafe {
        CoUninitialize();
    }

    for (remote_addresses, result) in candidates.into_iter().zip(results) {
        assert!(
            result.is_ok(),
            "firewall rejected RemoteAddresses={remote_addresses:?}: {result:?}"
        );
    }
}

#[test]
fn production_firewall_rule_network_scopes_are_accepted_by_firewall_com() {
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    assert!(hr.is_ok(), "CoInitializeEx failed: {hr:?}");

    let local_user_spec = "O:LSD:(A;;CC;;;S-1-5-18)";
    let offline_sid = "S-1-5-18";
    let blocked_remote_ports =
        blocked_loopback_tcp_remote_ports(&[8080]).expect("proxy-port complement should exist");
    let specs = [
        BlockRuleSpec {
            internal_name: OFFLINE_BLOCK_LOOPBACK_UDP_RULE_NAME,
            friendly_desc: OFFLINE_BLOCK_LOOPBACK_UDP_RULE_FRIENDLY,
            protocol: NET_FW_IP_PROTOCOL_UDP.0,
            local_user_spec,
            offline_sid,
            remote_addresses: Some(LOOPBACK_REMOTE_ADDRESSES),
            remote_ports: None,
        },
        BlockRuleSpec {
            internal_name: OFFLINE_BLOCK_LOOPBACK_TCP_RULE_NAME,
            friendly_desc: OFFLINE_BLOCK_LOOPBACK_TCP_RULE_FRIENDLY,
            protocol: NET_FW_IP_PROTOCOL_TCP.0,
            local_user_spec,
            offline_sid,
            remote_addresses: Some(LOOPBACK_REMOTE_ADDRESSES),
            remote_ports: Some(&blocked_remote_ports),
        },
        BlockRuleSpec {
            internal_name: OFFLINE_BLOCK_RULE_NAME,
            friendly_desc: OFFLINE_BLOCK_RULE_FRIENDLY,
            protocol: NET_FW_IP_PROTOCOL_ANY.0,
            local_user_spec,
            offline_sid,
            remote_addresses: Some(NON_LOOPBACK_REMOTE_ADDRESSES),
            remote_ports: None,
        },
    ];

    let results = specs.each_ref().map(|spec| unsafe {
        let rule: windows::core::Result<INetFwRule3> =
            CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER);
        match rule {
            Ok(rule) => configure_rule_network_scope(&rule, spec),
            Err(err) => Err(err.into()),
        }
    });

    unsafe {
        CoUninitialize();
    }

    for (spec, result) in specs.into_iter().zip(results) {
        assert!(
            result.is_ok(),
            "firewall rejected network scope for rule={} protocol={} remote_addresses={:?} remote_ports={:?}: {result:?}",
            spec.internal_name,
            spec.protocol,
            spec.remote_addresses,
            spec.remote_ports
        );
    }
}

#[test]
fn local_policy_modify_state_accepts_effective_policy() {
    assert!(validate_local_policy_modify_result(S_OK, NET_FW_MODIFY_STATE_OK).is_ok());
}

#[test]
fn local_policy_modify_state_rejects_ineffective_policy() {
    let err = validate_local_policy_modify_result(S_OK, NET_FW_MODIFY_STATE_GP_OVERRIDE)
        .expect_err("group-policy override should fail sandbox firewall setup");
    let failure = err
        .downcast_ref::<SetupFailure>()
        .expect("expected setup failure");

    assert_eq!(
        failure.code,
        SetupErrorCode::HelperFirewallPolicyIneffective
    );
}

#[test]
fn local_policy_modify_state_rejects_partial_profile_coverage() {
    let err = validate_local_policy_modify_result(S_FALSE, NET_FW_MODIFY_STATE_OK)
        .expect_err("partial profile coverage should fail sandbox firewall setup");
    let failure = err
        .downcast_ref::<SetupFailure>()
        .expect("expected setup failure");

    assert_eq!(
        failure.code,
        SetupErrorCode::HelperFirewallPolicyIneffective
    );
}
