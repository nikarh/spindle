import type { FilesystemSummary, Planned, Scrub } from '../api/generated/api'
import { progress, relative } from './format'

export function scrubErrorCount(scrub: Scrub): number {
  const e = scrub.errors
  return e.readErrors + e.csumErrors + e.verifyErrors + e.superErrors
}

export function taskLabel(task: string): string {
  switch (task) {
    case 'short':
      return 'Short self-test'
    case 'long':
      return 'Extended self-test'
    case 'conveyance':
      return 'Conveyance self-test'
    case 'selective':
      return 'Extended self-test segment'
    case 'pass':
      return 'Extended self-test, in segments'
    case 'unknown':
      return 'Self-test'
    case 'scrub':
      return 'Scrub'
    default:
      return task
  }
}

/** When a planned task runs, in words. */
/** How far a planned task has got: a long test's is the whole disk, not the slice running now. */
function progressText(p: Planned): string {
  const done = progress(p.progress ?? 0)
  return p.task === 'long' ? `${done} of the disk read` : `${done} done`
}

export function plannedWhen(p: Planned, now: number): string {
  const done = p.progress === null ? '' : `, ${progressText(p)}`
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

/** When a planned task runs, short enough for the right of a phone's row next to its title, why it waits, if it
 * does, and how far a paused one got (for a line of its own). */
export function plannedShort(
  p: Planned,
  now: number,
): { when: string; why: string | null; done: string | null } {
  if (p.running)
    return {
      when:
        p.progress === null
          ? 'running'
          : `running, ${progress(p.progress)}${p.task === 'long' ? ' of disk' : ''}`,
      why: null,
      done: null,
    }
  if (p.waiting !== null) return { when: 'due, waits', why: p.waiting, done: null }
  if (p.paused)
    return {
      when: p.next * 1000 <= now ? 'goes on soon' : `goes on ${relative(p.next, now)}`,
      why: null,
      done:
        p.progress === null
          ? null
          : `${progressText(p).charAt(0).toUpperCase()}${progressText(p).slice(1)}`,
    }
  return { when: plannedWhen(p, now), why: null, done: null }
}

function scrubResult(s: Scrub): string {
  const errors = scrubErrorCount(s)
  if (errors === 0) return 'no errors'
  if (s.errors.uncorrectableErrors > 0)
    return `${String(errors)} errors, ${String(s.errors.uncorrectableErrors)} not repaired`
  return `${String(errors)} errors, all repaired`
}

/** How far a scrub that ended early got: "37% read", "read nothing". */
export function scrubRead(s: Scrub): string {
  if (s.bytesDone === 0) return 'read nothing'
  if (s.bytesTotal === 0) return 'read some'
  return `${progress((s.bytesDone * 100) / s.bytesTotal)} read`
}

/** The latest scrub of a filesystem, in one line: one that ended early (failed, canceled) isn't taken for the last
 * scrub, which is the last one that read everything. */
export function scrubLine(fs: FilesystemSummary, now: number): string {
  const s = fs.scrub
  const completed = fs.completed
  if (s === null) return 'Never scrubbed'
  const done = s.bytesTotal > 0 ? `, ${progress((s.bytesDone * 100) / s.bytesTotal)} done` : ''
  if (s.status === 'running') return `Scrubbing since ${relative(s.startedAt, now)}${done}`
  if (s.status === 'paused')
    return s.pausedBy === 'user' ? `Scrub paused${done}` : `Scrub paused until its hours${done}`
  const last =
    completed === null
      ? 'never scrubbed through'
      : `scrubbed ${relative(completed.finishedAt ?? completed.startedAt, now)}: ${scrubResult(completed)}`
  if (completed !== null && completed.id === s.id)
    return last.charAt(0).toUpperCase() + last.slice(1)
  return `Scrub ${s.status} ${relative(s.finishedAt ?? s.startedAt, now)}, ${scrubRead(s)} · ${last}`
}
