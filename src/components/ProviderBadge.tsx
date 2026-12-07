import type { Component } from "solid-js";
import { PROVIDER_META, type ProviderId } from "../api/types";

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
      onClick={() => props.onSelect?.(props.provider)}
      title={meta().label}
      class={`inline-flex items-center justify-center rounded border px-1.5 py-0.5 font-mono text-[11px] font-medium tracking-wide transition-colors ${
        props.active
          ? "border-accent-sky bg-accent-sky/15 text-accent-sky"
          : isAvailable()
            ? `border-border-subtle bg-bg-surface hover:bg-bg-hover ${meta().accentClass}`
            : "cursor-not-allowed border-border-subtle/50 bg-bg-base text-text-secondary/40 opacity-50"
      }`}
    >
      {meta().code}
    </button>
  );
};
