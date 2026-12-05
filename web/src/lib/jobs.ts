// What runs now, and which jobs may run together: as the server decides (crates/spindle/src/jobs.rs), to disable
// buttons with the reason before a click rather than after it.

import type { Job, JobDisk } from '../api/generated/api'
import { progress } from './format'

function names(disks: JobDisk[]): string {
  const n = disks.map((d) => d.name)
  if (n.length <= 1) return n.join('')
  return `${n.slice(0, -1).join(', ')} and ${n.at(-1) ?? ''}`
}

/** How far a job is: exact, or an estimate (a test the disk reports in steps of ten), which says so. */
/** Percent done at `now` (ms): an estimated one moves on with the time, within the step the disk last reported. */
export function percentOf(job: Job, now: number = Date.now()): number | null {
  const e = job.estimate
  if (e === null) return job.percent
  const share = ((now / 1000 - job.startedAt) * 100) / e.seconds
  return Math.min(e.top, Math.max(e.bottom, share))
}

export function jobProgress(job: Job, now: number = Date.now()): string {
  const percent = percentOf(job, now)
  if (percent === null) return ''
  return job.estimated ? `≈${progress(Math.floor(percent))} (est.)` : progress(percent)
}

/** A running job in words: "sda runs an extended self-test, 42% done". */
export function describe(job: Job, on: JobDisk[] = []): string {
  const done = job.percent === null ? '' : `, ${jobProgress(job)} done`
  switch (job.kind) {
    case 'scrub':
      return on.length === 0
        ? `${job.subject} is being scrubbed${done}`
        : `${job.subject} is being scrubbed on ${names(on)}${done}`
    case 'long':
      return `${job.subject} runs an extended self-test${done}`
    case 'selective':
      return `${job.subject} runs a segment of its extended self-test${done}`
    case 'short':
      return `${job.subject} runs a short self-test${done}`
    case 'conveyance':
      return `${job.subject} runs a conveyance self-test${done}`
    case 'pass':
      return `${job.subject}’s extended self-test in segments is paused${done}`
    default:
      return `${job.subject} runs a self-test something else started${done}`
  }
}

/** Why a long job (a scrub, an extended self-test) on these disks can't start now: one runs on one of them. */
export function overlap(jobs: Job[] | undefined, diskIds: number[]): string | null {
  for (const j of jobs ?? []) {
    if (!j.long || j.pausedBy !== null) continue
    const shared = j.disks.filter((d) => diskIds.includes(d.id))
    if (shared.length > 0) return describe(j, shared)
  }
  return null
}

export function capitalize(s: string): string {
  return s.charAt(0).toUpperCase() + s.slice(1)
}
