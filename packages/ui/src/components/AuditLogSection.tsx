import { useEffect, useId, useState } from "react";
import { Empty, Spinner } from "@crackrammer/prism-design-react";
import { HardDrive, RefreshCw, TriangleAlert } from "lucide-react";
import { Button } from "../controls";
import { usePrismUi } from "../i18n";
import type { AuditLogEntry, HostAdminAdapter } from "../types";

interface Props {
  adapter: HostAdminAdapter;
  revision: number;
  onRefresh: () => void;
}

interface Snapshot {
  adapter: HostAdminAdapter;
  revision: number;
  entries: AuditLogEntry[];
  failed: boolean;
}

export function AuditLogSection({ adapter, revision, onRefresh }: Props) {
  const { locale, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const heading = useId();
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  const current = snapshot?.adapter === adapter ? snapshot : null;
  const pending = current?.revision !== revision;
  const failed = !pending && current?.failed;
  const entries = current?.entries ?? [];

  // Keep the last successful rows while refreshing this host. Never let an
  // earlier request overwrite a newer one or expose rows from another host.
  useEffect(() => {
    if (!adapter.getAuditLog) return;
    let cancelled = false;
    const read = async () => {
      try {
        const rows = await adapter.getAuditLog!();
        if (!cancelled) setSnapshot({ adapter, revision, entries: rows, failed: false });
      } catch {
        if (!cancelled) {
          setSnapshot((previous) => ({
            adapter,
            revision,
            entries: previous?.adapter === adapter ? previous.entries : [],
            failed: true,
          }));
        }
      }
    };
    void read();
    return () => { cancelled = true; };
  }, [adapter, revision]);

  if (!adapter.getAuditLog) return null;
  const label = zh ? "安全与会话审计日志" : "Connection & Operations Audit Log";
  const loading = zh ? "正在读取审计日志…" : "Loading audit log…";
  const columns = zh
    ? ["时间", "事件", "客户端 / 来源", "详情"]
    : ["Time", "Event", "Client / Peer", "Detail"];

  return (
    <section className="pl-section pl-audit" aria-labelledby={heading}>
      <div className="pl-audit-header">
        <h3 className="pl-section-title" id={heading}>
          <HardDrive size={15} aria-hidden="true" />
          {label}{entries.length > 0 && ` (${entries.length})`}
        </h3>
        <Button type="button" className="pl-btn" onClick={onRefresh} disabled={pending}>
          <RefreshCw size={13} aria-hidden="true" />
          {failed ? (zh ? "重试" : "Retry") : t("hosts.refresh")}
        </Button>
      </div>
      {pending && (
        <div className="pl-audit-message">
          <Spinner label={loading} />
          <span aria-hidden="true">{loading}</span>
        </div>
      )}
      {failed && (
        <div className="pl-audit-message pl-audit-warning" role="alert">
          <TriangleAlert size={16} aria-hidden="true" />
          <span>
            {entries.length
              ? zh ? "刷新失败，仍显示上次读取的记录。" : "Refresh failed. Showing the last available records."
              : zh ? "无法读取审计日志。请检查连接后重试。" : "Could not load the audit log. Check the connection and retry."}
          </span>
        </div>
      )}
      {!pending && !failed && !entries.length && (
        <Empty icon={null} title={zh ? "暂无审计事件记录" : "No audit log entries recorded yet"} />
      )}
      {entries.length > 0 && (
        <div className="pl-table-wrap" tabIndex={0} role="region" aria-label={label}>
          <table className="pl-table" aria-label={label}>
            <thead>
              <tr>{columns.map((title) => <th key={title} scope="col">{title}</th>)}</tr>
            </thead>
            <tbody>
              {entries.map((entry, index) => (
                <tr key={`${entry.timestamp_unix}-${index}`}>
                  <td className="font-mono" data-label={columns[0]}>
                    {new Date(entry.timestamp_unix * 1000).toLocaleString(zh ? "zh-CN" : "en-US")}
                  </td>
                  <td className="font-mono" data-label={columns[1]}>{entry.event}</td>
                  <td className="font-mono" data-label={columns[2]}>
                    {entry.client_name} · {entry.peer_addr}
                  </td>
                  <td data-label={columns[3]}>{entry.detail}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}
