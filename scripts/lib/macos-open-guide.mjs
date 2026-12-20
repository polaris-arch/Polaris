// The first-open guide and READMEs must never teach users to bypass system security.
export function macOpenGuideViolations(texts) {
  return Object.entries(texts)
    .filter(([, text]) => /\bxattr\s+-|\bspctl\s+--(?:master-disable|global-disable)/u.test(text))
    .map(([file]) => `${file} contains a security-bypass command`);
}
