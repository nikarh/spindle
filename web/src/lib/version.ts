// Versions as people read them: a release's number, a build of main's commit.

/** `0.2.0` for a release; for a build of main (`0.2.0-dev.205+abc1234`), its commit: `abc1234`. */
export function shortVersion(version: string): string {
  const commit = version.split('+')[1]
  return commit === undefined || commit === '' ? version : commit
}

interface Parsed {
  release: [number, number, number]
  /** A build of main (made after the release it is numbered after): its count of commits when it has one. */
  dev: number | null | undefined
}

function parse(version: string): Parsed | null {
  const m = /^(\d+)\.(\d+)\.(\d+)(-dev(?:\.(\d+))?)?(?:\+|$)/u.exec(version)
  if (m === null) return null
  const [, major, minor, patch, dev, count] = m
  return {
    release: [Number(major), Number(minor), Number(patch)],
    dev: dev === undefined ? undefined : count === undefined ? null : Number(count),
  }
}

/** Which of two different versions is older, when that can be told: `a`, `b`, or null (two builds of main of the
 * same release, without a count of commits, are only told apart by their commits). */
export function older(a: string, b: string): 'a' | 'b' | null {
  const pa = parse(a)
  const pb = parse(b)
  if (pa === null || pb === null) return null
  for (let i = 0; i < 3; i++) {
    const x = pa.release[i] ?? 0
    const y = pb.release[i] ?? 0
    if (x !== y) return x < y ? 'a' : 'b'
  }
  // The same release: a build of main comes after it.
  if (pa.dev === undefined && pb.dev !== undefined) return 'a'
  if (pb.dev === undefined && pa.dev !== undefined) return 'b'
  if (typeof pa.dev === 'number' && typeof pb.dev === 'number' && pa.dev !== pb.dev)
    return pa.dev < pb.dev ? 'a' : 'b'
  return null
}
