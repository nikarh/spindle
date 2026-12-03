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
    case 'scrub':
      return 'Scrub'
    default:
      return task
  }
}

/** When a planned task runs, in words. */
export function plannedWhen(p: Planned, now: number): string {
  if (p.running) return 'running now'
  if (p.waiting !== null)
    return `due; waits: ${p.waiting.charAt(0).toLowerCase()}${p.waiting.slice(1)}`
  if (p.next * 1000 <= now) return 'starting soon'
  return relative(p.next, now)
}

/** The latest scrub of a filesystem, in one line. */
export function scrubLine(fs: FilesystemSummary, now: number): string {
  const s = fs.scrub
  if (s === null) return 'Never scrubbed'
  if (s.status === 'running') return `Scrubbing since ${relative(s.startedAt, now)}`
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
