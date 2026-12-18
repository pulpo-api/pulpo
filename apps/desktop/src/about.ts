/** Who makes Pulpo, shown in the About dialog. */
export const AUTHOR = "Alejandro Hernández Rodríguez";
export const AUTHOR_URL = "https://github.com/ahrodriguez1163";
export const REPO_URL = "https://github.com/pulpo-api/pulpo";
export const ISSUES_URL = "https://github.com/pulpo-api/pulpo/issues";
export const DISCUSSIONS_URL = "https://github.com/pulpo-api/pulpo/discussions";
export const SITE_URL = "https://pulpo-api.github.io/";
export const PRICING_URL = "https://pulpo-api.github.io/#pricing";

const SYSTEMS: Record<string, string> = { windows: "Windows", macos: "macOS", linux: "Linux", android: "Android", ios: "iOS" };

/** "Windows (x86_64)": what the bug form asks for, and nothing about the person. */
export function systemName(os?: string, arch?: string): string {
  if (!os) return "";
  const name = SYSTEMS[os] ?? os;
  return arch ? `${name} (${arch})` : name;
}

/**
 * The bug form of the repository with Pulpo's version and the system filled in
 * (GitHub issue forms take a field's value from the query by its id).
 */
export function bugReportUrl(version: string, os?: string, arch?: string): string {
  const query = new URLSearchParams({ template: "bug.yml", version });
  const system = systemName(os, arch);
  if (system) query.set("os", system);
  return `${ISSUES_URL}/new?${query}`;
}
