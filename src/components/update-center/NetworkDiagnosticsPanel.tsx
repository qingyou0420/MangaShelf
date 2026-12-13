import { AlertCircle, CheckCircle2, RefreshCw } from "lucide-react";
import type {
  NetworkConnectivityReport,
  NetworkProxyMode,
} from "../../lib/types";

interface NetworkDiagnosticsPanelProps {
  proxyMode: NetworkProxyMode;
  customProxyInput: string;
  isProbingNetwork: boolean;
  isSavingProxy: boolean;
  networkReport: NetworkConnectivityReport | null;
  onSelectProxyMode: (mode: NetworkProxyMode) => void;
  onChangeCustomProxyInput: (value: string) => void;
  onSaveProxyAndProbe: (mode: NetworkProxyMode) => void;
  onProbeConnectivity: () => void;
}

export function NetworkDiagnosticsPanel({
  proxyMode,
  customProxyInput,
  isProbingNetwork,
  isSavingProxy,
  networkReport,
  onSelectProxyMode,
  onChangeCustomProxyInput,
  onSaveProxyAndProbe,
  onProbeConnectivity,
}: NetworkDiagnosticsPanelProps) {
  return (
    <div
      className="network-diag-panel"
      role="region"
      aria-label="代理设置与图源连通性"
    >
      <div className="network-diag-row">
        <span className="network-diag-label">代理模式：</span>
        <div
          className="segmented-control compact"
          role="group"
          aria-label="代理模式选择"
        >
          <button
            type="button"
            className={
              proxyMode === "system"
                ? "segmented-item active"
                : "segmented-item"
            }
            disabled={isSavingProxy || isProbingNetwork}
            onClick={() => {
              onSelectProxyMode("system");
              onSaveProxyAndProbe("system");
            }}
          >
            跟随系统代理
          </button>
          <button
            type="button"
            className={
              proxyMode === "custom"
                ? "segmented-item active"
                : "segmented-item"
            }
            disabled={isSavingProxy || isProbingNetwork}
            onClick={() => onSelectProxyMode("custom")}
          >
            自定义端口
          </button>
          <button
            type="button"
            className={
              proxyMode === "direct"
                ? "segmented-item active"
                : "segmented-item"
            }
            disabled={isSavingProxy || isProbingNetwork}
            onClick={() => {
              onSelectProxyMode("direct");
              onSaveProxyAndProbe("direct");
            }}
          >
            直连 / TUN
          </button>
        </div>

        {proxyMode === "custom" && (
          <div className="network-custom-input-group">
            <input
              type="text"
              className="search-input network-proxy-input"
              value={customProxyInput}
              onChange={(e) => onChangeCustomProxyInput(e.target.value)}
              placeholder="如 http://127.0.0.1:7897 或 socks5://127.0.0.1:10808"
              onKeyDown={(e) => {
                if (e.key === "Enter") {
                  e.preventDefault();
                  onSaveProxyAndProbe("custom");
                }
              }}
            />
            <button
              type="button"
              className="primary-action compact"
              disabled={
                isSavingProxy || isProbingNetwork || !customProxyInput.trim()
              }
              onClick={() => onSaveProxyAndProbe("custom")}
            >
              保存并检测
            </button>
          </div>
        )}

        <button
          type="button"
          className="secondary-action compact network-probe-btn"
          disabled={isProbingNetwork || isSavingProxy}
          onClick={onProbeConnectivity}
        >
          <RefreshCw
            size={13}
            className={isProbingNetwork ? "spin-icon" : undefined}
            aria-hidden="true"
          />
          {isProbingNetwork ? "检测中…" : "重新检测"}
        </button>
      </div>

      {networkReport && (
        <div className="network-diag-results">
          <div className="network-egress-pill">
            <span>
              当前生效：{networkReport.effectiveProxyUrl || "直连（无代理）"}
            </span>
            {networkReport.egressIp && (
              <strong>
                出口 IP：{networkReport.egressIp}
                {networkReport.egressRegion
                  ? ` [${networkReport.egressRegion}]`
                  : ""}
              </strong>
            )}
          </div>
          <div className="network-source-pills">
            {networkReport.sources.map((src) => (
              <span
                key={src.key}
                className={
                  src.reachable
                    ? "network-source-chip ok"
                    : "network-source-chip fail"
                }
              >
                {src.reachable ? (
                  <CheckCircle2 size={13} aria-hidden="true" />
                ) : (
                  <AlertCircle size={13} aria-hidden="true" />
                )}
                <strong>{src.label}</strong>
                <span>{src.detail}</span>
              </span>
            ))}
          </div>
          {networkReport.diagnosticHint && (
            <p className="network-diag-hint">{networkReport.diagnosticHint}</p>
          )}
        </div>
      )}
    </div>
  );
}
