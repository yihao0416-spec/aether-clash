/**
 * mihomo `/connections` reports `chains` ordered from the final outbound back
 * to the top-level inbound group (`chains[0]` is the leaf outbound that actually
 * carries traffic, e.g. `["qa-outbound", "qa-group"]`).
 */
export function exitNodeName(chains: readonly string[] | null | undefined): string | null {
  if (!chains?.length) return null;
  const first = chains[0]?.trim();
  return first ? first : null;
}

/** Human-readable chain in traffic direction: top-level group → … → leaf outbound. */
export function formatChainText(chains: readonly string[] | null | undefined): string {
  if (!chains?.length) return '';
  return [...chains].reverse().join(' → ');
}
