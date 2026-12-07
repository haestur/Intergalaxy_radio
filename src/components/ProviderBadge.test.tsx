import "@testing-library/jest-dom/vitest";
import { render, screen } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { ProviderBadge } from "./ProviderBadge";

describe("ProviderBadge", () => {
  it("renders short code for Yandex Music and calls onSelect", () => {
    const onSelect = vi.fn();
    render(() => (
      <ProviderBadge provider="yandex" active={true} onSelect={onSelect} />
    ));

    const badge = screen.getByRole("button", { name: "YM" });
    expect(badge.className).toContain("text-accent-sky");
    badge.click();
    expect(onSelect).toHaveBeenCalledWith("yandex");
  });

  it("disables badge when source is unavailable", () => {
    render(() => <ProviderBadge provider="spotify" available={false} />);
    const badge = screen.getByRole("button", { name: "SP" });
    expect(badge).toBeDisabled();
  });
});
