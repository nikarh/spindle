// Versions as people read them: a release's number, a build of main's commit.

/** `0.2.0` for a release; for a build of main (`0.2.0-dev.205+abc1234`), its commit: `abc1234`. */
export function shortVersion(version: string): string {
  const commit = version.split('+')[1]
  return commit === undefined || commit === '' ? version : commit
}

/** What orders versions: the release, then (before it) the builds of main by their number of commits. */
function rank(version: string): number[] | null {
  const m = /^(\d+)\.(\d+)\.(\d+)(?:-dev\.(\d+))?/u.exec(version)
  if (m === null) return null
  const [, major, minor, patch, dev] = m
  // A release comes after every build of main before it.
  return [Number(major), Number(minor), Number(patch), dev === undefined ? Infinity : Number(dev)]
}

/** Which of two different versions is older, if that can be told: `a`, `b` or null. */
export function older(a: string, b: string): 'a' | 'b' | null {
  const ra = rank(a)
  const rb = rank(b)
  if (ra === null || rb === null) return null
  for (let i = 0; i < ra.length; i++) {
    const x = ra[i] ?? 0
    const y = rb[i] ?? 0
    if (x !== y) return x < y ? 'a' : 'b'
  }
  return null
}
