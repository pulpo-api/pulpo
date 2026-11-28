/** Chat conversations by collection, in memory while the app runs: one company's
 * conversation never shows in another company's collection. */
export const conversations = new Map<string, unknown[]>();
