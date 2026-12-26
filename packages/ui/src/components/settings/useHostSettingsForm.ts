import { useCallback, useState } from "react";
import type {
  AdminOverviewResponse,
  AdminSettingsPatch,
  HostAdminAdapter,
  HostAppConfig,
} from "../../types";

export interface UseHostSettingsFormOptions {
  adapter: HostAdminAdapter;
  overview: AdminOverviewResponse | null;
  setOverview: (ov: AdminOverviewResponse | null) => void;
  enabled?: boolean;
  onSuccess?: (msg: string) => void;
  onError?: (msg: string) => void;
  onAfterPatch?: (patch: AdminSettingsPatch, next: AdminOverviewResponse) => Promise<void> | void;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
}

export interface HostSettingsFormState {
  busy: boolean;
  setBusy: React.Dispatch<React.SetStateAction<boolean>>;
  hostNameDraft: string;
  setHostNameDraft: React.Dispatch<React.SetStateAction<string>>;
  bindIpDraft: string;
  setBindIpDraft: React.Dispatch<React.SetStateAction<string>>;
  tcpPortDraft: string;
  setTcpPortDraft: React.Dispatch<React.SetStateAction<string>>;
  udpPortDraft: string;
  setUdpPortDraft: React.Dispatch<React.SetStateAction<string>>;
  webPortDraft: string;
  setWebPortDraft: React.Dispatch<React.SetStateAction<string>>;
  adminPortDraft: string;
  setAdminPortDraft: React.Dispatch<React.SetStateAction<string>>;
  tlsCertDraft: string;
  setTlsCertDraft: React.Dispatch<React.SetStateAction<string>>;
  tlsKeyDraft: string;
  setTlsKeyDraft: React.Dispatch<React.SetStateAction<string>>;
  hostRelayDraft: string;
  setHostRelayDraft: React.Dispatch<React.SetStateAction<string>>;
  hostRelayKeyDraft: string;
  setHostRelayKeyDraft: React.Dispatch<React.SetStateAction<string>>;
  unattendedPwDraft: string;
  setUnattendedPwDraft: React.Dispatch<React.SetStateAction<string>>;
  hostFileDirDraft: string;
  setHostFileDirDraft: React.Dispatch<React.SetStateAction<string>>;
  hostFileRateDraft: string;
  setHostFileRateDraft: React.Dispatch<React.SetStateAction<string>>;
  hostBrowserRootDraft: string;
  setHostBrowserRootDraft: React.Dispatch<React.SetStateAction<string>>;
  hostBitrateDraft: number;
  setHostBitrateDraft: React.Dispatch<React.SetStateAction<number>>;
  fecMinParityDraft: string;
  setFecMinParityDraft: React.Dispatch<React.SetStateAction<string>>;
  swThreadsDraft: string;
  setSwThreadsDraft: React.Dispatch<React.SetStateAction<string>>;
  swVbvMsDraft: string;
  setSwVbvMsDraft: React.Dispatch<React.SetStateAction<string>>;
  swCrfDraft: string;
  setSwCrfDraft: React.Dispatch<React.SetStateAction<string>>;
  prepCmdDraft: string;
  setPrepCmdDraft: React.Dispatch<React.SetStateAction<string>>;
  undoCmdDraft: string;
  setUndoCmdDraft: React.Dispatch<React.SetStateAction<string>>;
  appsDraft: HostAppConfig[];
  setAppsDraft: React.Dispatch<React.SetStateAction<HostAppConfig[]>>;
  hydrateDrafts: (ov: AdminOverviewResponse) => void;
  patchHost: (patch: AdminSettingsPatch, okMsg?: string) => Promise<AdminOverviewResponse | null>;
}

/**
 * Single source of truth for Host settings drafts, hydration, and atomic PATCH persistence.
 * Shared by both `UnifiedSettingsCenter` and `HostAdminConsole` so the two views never drift.
 */
export function useHostSettingsForm({
  adapter,
  setOverview,
  enabled = true,
  onSuccess,
  onError,
  onAfterPatch,
  onAdminPortRebound,
}: UseHostSettingsFormOptions): HostSettingsFormState {
  const [busy, setBusy] = useState(false);

  const [hostNameDraft, setHostNameDraft] = useState("");
  const [bindIpDraft, setBindIpDraft] = useState("0.0.0.0");
  const [tcpPortDraft, setTcpPortDraft] = useState("48989");
  const [udpPortDraft, setUdpPortDraft] = useState("48990");
  const [webPortDraft, setWebPortDraft] = useState("48991");
  const [adminPortDraft, setAdminPortDraft] = useState("48992");
  const [tlsCertDraft, setTlsCertDraft] = useState("");
  const [tlsKeyDraft, setTlsKeyDraft] = useState("");
  const [hostRelayDraft, setHostRelayDraft] = useState("");
  const [hostRelayKeyDraft, setHostRelayKeyDraft] = useState("");
  const [unattendedPwDraft, setUnattendedPwDraft] = useState("");
  const [hostFileDirDraft, setHostFileDirDraft] = useState("");
  const [hostFileRateDraft, setHostFileRateDraft] = useState("25");
  const [hostBrowserRootDraft, setHostBrowserRootDraft] = useState("");
  const [hostBitrateDraft, setHostBitrateDraft] = useState(80);
  const [fecMinParityDraft, setFecMinParityDraft] = useState("10");
  const [swThreadsDraft, setSwThreadsDraft] = useState("0");
  const [swVbvMsDraft, setSwVbvMsDraft] = useState("40");
  const [swCrfDraft, setSwCrfDraft] = useState("23");
  const [prepCmdDraft, setPrepCmdDraft] = useState("");
  const [undoCmdDraft, setUndoCmdDraft] = useState("");
  const [appsDraft, setAppsDraft] = useState<HostAppConfig[]>([]);

  const hydrateDrafts = useCallback((ov: AdminOverviewResponse) => {
    setHostNameDraft(ov.settings.host_name);
    setBindIpDraft(ov.settings.bind_ip);
    setTcpPortDraft(String(ov.settings.tcp_port));
    setUdpPortDraft(String(ov.settings.udp_port));
    setWebPortDraft(String(ov.settings.web_port));
    setAdminPortDraft(String(ov.settings.admin_port));
    setTlsCertDraft(ov.settings.web_tls_cert ?? "");
    setTlsKeyDraft(ov.settings.web_tls_key ?? "");
    setHostRelayDraft(ov.settings.relay_server ?? "");
    setHostRelayKeyDraft("");
    setHostFileDirDraft(ov.settings.file_save_dir);
    setHostFileRateDraft(String(ov.settings.file_rate_limit_mbps));
    setHostBrowserRootDraft(ov.settings.file_browser_root ?? "");
    setHostBitrateDraft(Math.max(5, Math.min(200, Math.round(ov.settings.max_bitrate_kbps / 1000))));
    setFecMinParityDraft(String(ov.settings.fec_min_parity_percent));
    setSwThreadsDraft(String(ov.settings.sw_threads));
    setSwVbvMsDraft(String(ov.settings.sw_vbv_ms));
    setSwCrfDraft(String(ov.settings.sw_crf));
    setPrepCmdDraft(ov.settings.global_prep_cmd ?? "");
    setUndoCmdDraft(ov.settings.global_undo_cmd ?? "");
    setAppsDraft(ov.settings.apps ?? []);
  }, []);

  const patchHost = useCallback(
    async (patch: AdminSettingsPatch, okMsg?: string): Promise<AdminOverviewResponse | null> => {
      if (!enabled) return null;
      setBusy(true);
      try {
        const next = await adapter.updateSettings(patch);
        setOverview(next);
        // Sync only fields touched by this patch so unrelated dirty form drafts stay intact.
        if (patch.host_name !== undefined) setHostNameDraft(next.settings.host_name);
        if (patch.bind_ip !== undefined) setBindIpDraft(next.settings.bind_ip);
        if (patch.tcp_port !== undefined) setTcpPortDraft(String(next.settings.tcp_port));
        if (patch.udp_port !== undefined) setUdpPortDraft(String(next.settings.udp_port));
        if (patch.web_port !== undefined) setWebPortDraft(String(next.settings.web_port));
        if (patch.admin_port !== undefined) setAdminPortDraft(String(next.settings.admin_port));
        if (patch.web_tls_cert !== undefined) setTlsCertDraft(next.settings.web_tls_cert ?? "");
        if (patch.web_tls_key !== undefined) setTlsKeyDraft(next.settings.web_tls_key ?? "");
        if (patch.relay_server !== undefined) setHostRelayDraft(next.settings.relay_server ?? "");
        if (patch.relay_key !== undefined) setHostRelayKeyDraft("");
        if (patch.file_save_dir !== undefined) setHostFileDirDraft(next.settings.file_save_dir);
        if (patch.file_rate_limit_mbps !== undefined) {
          setHostFileRateDraft(String(next.settings.file_rate_limit_mbps));
        }
        if (patch.file_browser_root !== undefined) {
          setHostBrowserRootDraft(next.settings.file_browser_root ?? "");
        }
        if (patch.max_bitrate_kbps !== undefined) {
          setHostBitrateDraft(Math.max(5, Math.min(200, Math.round(next.settings.max_bitrate_kbps / 1000))));
        }
        if (patch.fec_min_parity_percent !== undefined) {
          setFecMinParityDraft(String(next.settings.fec_min_parity_percent));
        }
        if (patch.sw_threads !== undefined) setSwThreadsDraft(String(next.settings.sw_threads));
        if (patch.sw_vbv_ms !== undefined) setSwVbvMsDraft(String(next.settings.sw_vbv_ms));
        if (patch.sw_crf !== undefined) setSwCrfDraft(String(next.settings.sw_crf));
        if (patch.global_prep_cmd !== undefined) setPrepCmdDraft(next.settings.global_prep_cmd ?? "");
        if (patch.global_undo_cmd !== undefined) setUndoCmdDraft(next.settings.global_undo_cmd ?? "");
        if (patch.apps !== undefined) setAppsDraft(next.settings.apps ?? []);
        await onAfterPatch?.(patch, next);
        if (next.rebound_admin_port && onAdminPortRebound) {
          onAdminPortRebound(next.rebound_admin_port, next.rebound_bootstrap_url);
        } else if (okMsg) {
          onSuccess?.(okMsg);
        }
        return next;
      } catch (err) {
        onError?.(err instanceof Error ? err.message : String(err));
        return null;
      } finally {
        setBusy(false);
      }
    },
    [adapter, enabled, onAdminPortRebound, onAfterPatch, onError, onSuccess, setOverview],
  );

  return {
    busy,
    setBusy,
    hostNameDraft,
    setHostNameDraft,
    bindIpDraft,
    setBindIpDraft,
    tcpPortDraft,
    setTcpPortDraft,
    udpPortDraft,
    setUdpPortDraft,
    webPortDraft,
    setWebPortDraft,
    adminPortDraft,
    setAdminPortDraft,
    tlsCertDraft,
    setTlsCertDraft,
    tlsKeyDraft,
    setTlsKeyDraft,
    hostRelayDraft,
    setHostRelayDraft,
    hostRelayKeyDraft,
    setHostRelayKeyDraft,
    unattendedPwDraft,
    setUnattendedPwDraft,
    hostFileDirDraft,
    setHostFileDirDraft,
    hostFileRateDraft,
    setHostFileRateDraft,
    hostBrowserRootDraft,
    setHostBrowserRootDraft,
    hostBitrateDraft,
    setHostBitrateDraft,
    fecMinParityDraft,
    setFecMinParityDraft,
    swThreadsDraft,
    setSwThreadsDraft,
    swVbvMsDraft,
    setSwVbvMsDraft,
    swCrfDraft,
    setSwCrfDraft,
    prepCmdDraft,
    setPrepCmdDraft,
    undoCmdDraft,
    setUndoCmdDraft,
    appsDraft,
    setAppsDraft,
    hydrateDrafts,
    patchHost,
  };
}
