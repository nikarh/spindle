import type { FilesystemSummary, Planned, Scrub } from '../api/generated/api'
import { relative } from './format'

export function scrubErrorCount(scrub: Scrub): number {
  const e = scrub.errors
  return e.readErrors + e.csumErrors + e.verifyErrors + e.superErrors
}

export function taskLabel(task: string): string {
  switch (task) {
    case 'short':
      return 'Short self-test'
    case 'long':
      return 'Long self-test'
    case 'selective':
      return 'Long test slice'
    case 'unknown':
      return 'Self-test'
    case 'scrub':
      return 'Scrub'
    default:
      return task
  }
}

/** When a planned task runs, in words. */
export function plannedWhen(p: Planned, now: number): string {
  const done = p.progress === null ? '' : `, ${String(p.progress)}% done`
  if (p.running) return `running now${done}`
  if (p.paused && p.waiting === null) {
    const when = p.next * 1000 <= now ? 'goes on soon' : `goes on ${relative(p.next, now)}`
    return `${when}${done}`
  }
  if (p.waiting !== null)
    return `due; waits: ${p.waiting.charAt(0).toLowerCase()}${p.waiting.slice(1)}`
  if (p.next * 1000 <= now) return 'starting soon'
  return relative(p.next, now)
}

/** The latest scrub of a filesystem, in one line. */
export function scrubLine(fs: FilesystemSummary, now: number): string {
  const s = fs.scrub
  if (s === null) return 'Never scrubbed'
  const done =
    s.bytesTotal > 0
      ? `, ${String(Math.min(100, Math.floor((s.bytesDone * 100) / s.bytesTotal)))}% done`
      : ''
  if (s.status === 'running') return `Scrubbing since ${relative(s.startedAt, now)}${done}`
  if (s.status === 'paused')
    return s.pausedBy === 'user' ? `Scrub paused${done}` : `Scrub paused until its hours${done}`
  const errors = scrubErrorCount(s)
  const at = relative(s.finishedAt ?? s.startedAt, now)
  let result: string
  if (s.status === 'finished') {
    if (errors === 0) result = 'no errors'
    else if (s.errors.uncorrectableErrors > 0)
      result = `${String(errors)} errors, ${String(s.errors.uncorrectableErrors)} not repaired`
    else result = `${String(errors)} errors, all repaired`
  } else result = s.status
  return `Scrubbed ${at}: ${result}`
}
