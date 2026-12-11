import type { Component } from "solid-js";
import { PROVIDER_META, type ProviderId } from "../api/types";
import { hapticTap } from "../utils/haptics";

export interface ProviderBadgeProps {
  provider: ProviderId;
  active?: boolean;
  available?: boolean;
  onSelect?: (provider: ProviderId) => void;
}

export const ProviderBadge: Component<ProviderBadgeProps> = (props) => {
  const meta = () => PROVIDER_META[props.provider];
  const isAvailable = () => props.available ?? true;

  return (
    <button
      type="button"
      disabled={!isAvailable()}
      onClick={(e) => {
        if (props.onSelect) {
          e.stopPropagation();
          hapticTap();
          props.onSelect(props.provider);
        }
      }}
      title={meta().label}
      class={`relative inline-flex items-center justify-center gap-1 rounded-[10px] border px-2 py-0.5 font-mono text-[11px] font-semibold tracking-wide transition-all ${
        props.active
          ? "border-accent-sky/80 bg-accent-sky/20 text-accent-sky shadow-[0_0_12px_-2px_rgba(56,189,248,0.65)] ring-1 ring-white/40"
          : isAvailable()
            ? `border-border-subtle bg-bg-surface/70 hover:bg-bg-hover ${meta().accentClass}`
            : "cursor-not-allowed border-border-subtle/40 bg-bg-base/40 text-text-secondary/40 opacity-45"
      }`}
    >
      <span
        aria-hidden="true"
        class="brand-ring inline-block h-2 w-2 shrink-0 rounded-full"
        style={{
          "background-color": props.active ? "#38BDF8" : meta().badgeBg,
        }}
      />
      <span>{meta().code}</span>
    </button>
  );
};
