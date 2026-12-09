// What runs now, with what stops it: the first thing on the overview while anything runs. The schedule only says
// which of its tasks runs, and how far it got.

import { Button, Progress } from '@mantine/core'
import {
  IconPlayerPause,
  IconPlayerPlay,
  IconPlayerStop,
  IconStethoscope,
  IconZzz,
  IconRefreshDot,
} from '@tabler/icons-react'

import type { Job } from '../api/generated/api'
import { useAction } from '../api/hooks'
import { ConfirmButton } from '../components/Confirm'
import { Section } from '../components/ui'
import { bytes, progress, relative, when } from '../lib/format'
import { capitalize, jobProgress, overlap, percentOf } from '../lib/jobs'
import { diskHref, filesystemHref } from '../lib/router'
import { taskLabel } from '../lib/tasks'
import classes from './Running.module.css'

function origin(job: Job): string {
  switch (job.origin) {
    case 'schedule':
      return 'by the schedule'
    case 'manual':
      return 'from here'
    case 'external':
      return 'by something else'
    case '':
      return 'starting'
    default:
      return job.origin
  }
}

/** What a paused job waits for before it can go on, if anything: said under it, across the card. */
function waitsFor(job: Job, jobs: Job[]): string | null {
  if (job.kind === 'pass') return overlap(jobs, [job.deviceId ?? 0])
  if (job.kind === 'scrub' && job.pausedBy !== null)
    return overlap(
      jobs,
      job.disks.map((d) => d.id),
    )
  return null
}

function ScrubActions({ job, blocked }: { job: Job; blocked: string | null }) {
  const id = job.filesystemId ?? 0
  const pause = useAction('scrub.pause', 'Scrub paused')
  const resume = useAction('scrub.resume', `Scrubbing ${job.subject} again`)
  const cancel = useAction('scrub.cancel', 'Scrub canceled')
  const paused = job.pausedBy !== null
  return (
    <>
      {paused ? (
        <Button
          size="sm"
          variant="default"
          leftSection={<IconPlayerPlay size={16} />}
          loading={resume.isPending}
          disabled={blocked !== null}
          title={blocked === null ? undefined : capitalize(blocked)}
          onClick={() => {
            resume.mutate({ id })
          }}
        >
          Resume
        </Button>
      ) : (
        job.origin !== 'external' && (
          <Button
            size="sm"
            variant="default"
            leftSection={<IconPlayerPause size={16} />}
            loading={pause.isPending}
            onClick={() => {
              pause.mutate({ id })
            }}
          >
            Pause
          </Button>
        )
      )}
      <ConfirmButton
        size="sm"
        variant="default"
        leftSection={<IconPlayerStop size={16} />}
        loading={cancel.isPending}
        label="Cancel"
        title={`Cancel the scrub of ${job.subject}?`}
        confirm="Cancel the scrub"
        onConfirm={() => {
          cancel.mutate({ id })
        }}
      >
        <p>
          It stops for good
          {job.percent === null ? '' : ` at ${progress(job.percent)}`}: the next scrub reads
          everything again from the start, and this one doesn&rsquo;t count as a scrub.
        </p>
        {job.origin !== 'external' && !paused && <p>Pause keeps its place instead.</p>}
      </ConfirmButton>
    </>
  )
}

/** A long pass between its slices: going on now reads the rest of the disk in one test. */
function PassActions({ job, blocked }: { job: Job; blocked: string | null }) {
  const resume = useAction('device.test', `Extended self-test of ${job.subject} goes on`)
  return (
    <Button
      size="sm"
      variant="default"
      leftSection={<IconPlayerPlay size={16} />}
      loading={resume.isPending}
      disabled={blocked !== null}
      title={
        blocked === null
          ? 'Reads the rest of the disk now, in one self-test that runs past the hours'
          : capitalize(blocked)
      }
      onClick={() => {
        resume.mutate({ id: job.deviceId ?? 0, kind: 'segments' })
      }}
    >
      Resume
    </Button>
  )
}

function abortText(job: Job): string {
  switch (job.kind) {
    case 'long':
      return `An extended self-test can’t go on where it stopped: the next one reads the disk from the start${job.percent === null || job.percent === 0 ? '' : `, and the ${jobProgress(job)} read so far is lost`}.`
    case 'selective':
      return 'An extended self-test in segments keeps what it has read: it resumes from here, from the menu or in its next hours.'
    default:
      return 'It is recorded as aborted.'
  }
}

function TestActions({ job }: { job: Job }) {
  // A slice of a long pass keeps its place: stopping it pauses the pass.
  const pause = job.kind === 'selective'
  const abort = useAction(
    'device.testAbort',
    pause ? 'Extended self-test paused' : 'Self-test stopped',
  )
  return (
    <ConfirmButton
      size="sm"
      variant="default"
      leftSection={pause ? <IconPlayerPause size={16} /> : <IconPlayerStop size={16} />}
      loading={abort.isPending}
      label={pause ? 'Pause' : 'Stop'}
      title={`${pause ? 'Pause' : 'Stop'} the ${taskLabel(job.kind).toLowerCase()} on ${job.subject}?`}
      confirm={pause ? 'Pause the test' : 'Stop the test'}
      onConfirm={() => {
        abort.mutate({ id: job.deviceId ?? 0 })
      }}
    >
      <p>{abortText(job)}</p>
    </ConfirmButton>
  )
}

function JobRow({ job, jobs, now }: { job: Job; jobs: Job[]; now: number }) {
  const scrub = job.kind === 'scrub'
  const pass = job.kind === 'pass'
  const paused = job.pausedBy !== null
  const blocked = waitsFor(job, jobs)
  const link = scrub ? filesystemHref(job.filesystemId ?? 0) : diskHref(job.deviceId ?? 0)
  const Icon = scrub ? IconRefreshDot : IconStethoscope
  let state: string
  if (pass)
    state =
      job.pausedBy === 'user'
        ? 'Paused from here: goes on when resumed'
        : 'Paused: the next segment goes on in its hours'
  else if (paused)
    state = job.pausedBy === 'user' ? 'Paused from here' : 'Paused: goes on in its next hours'
  else if (job.asleep) state = 'Disk asleep'
  else state = 'Running'
  const percent = percentOf(job, now)
  const fraction = percent === null ? null : percent / 100
  const elapsed = now / 1000 - job.startedAt
  // A scrub's bytes, and a slice's sectors read, are exact: they give a time to finish. A whole test, which the disk
  // reports in tens, gives one from its estimate: the time the disk says it takes while it keeps to it, else what the
  // step it reports allows.
  const exact = scrub || job.bytesTotal > 0
  const estimated = !exact && job.estimate !== null
  const eta =
    (exact || estimated) && !paused && !job.asleep && fraction !== null && fraction > 0.01
      ? job.startedAt + elapsed / fraction
      : null
  return (
    <li className={classes.job} data-paused={paused || undefined}>
      <div className={classes.title}>
        <Icon size={18} className={classes.icon} aria-hidden />
        <span>
          {scrub ? 'Scrub' : taskLabel(job.kind)} ·{' '}
          <a className="plain mono" href={link}>
            {job.subject}
          </a>
        </span>
      </div>
      <div className={classes.actions}>
        {scrub ? (
          <ScrubActions job={job} blocked={blocked} />
        ) : pass ? (
          <PassActions job={job} blocked={blocked} />
        ) : (
          <TestActions job={job} />
        )}
      </div>
      <div className={classes.body}>
        <Progress
          value={percent ?? 0}
          color={paused || job.asleep ? 'gray' : 'oxide'}
          size="sm"
          animated={!paused && !job.asleep}
          aria-label="Done"
        />
        <div className={classes.facts}>
          <span className={classes.state}>
            {state}
            {job.percent === null
              ? ''
              : `, ${jobProgress(job, now)} ${job.kind === 'selective' ? 'of this segment' : pass ? 'of the disk read' : 'done'}`}
          </span>
          {job.bytesTotal > 0 && (
            <span>
              {bytes(job.bytesDone)} of {bytes(job.bytesTotal)}
            </span>
          )}
          {eta !== null && eta > now / 1000 + 60 && (
            <span>
              {estimated ? `≈ done ${relative(eta, now)} (est.)` : `done ${relative(eta, now)}`}
            </span>
          )}
          {job.firstLba !== null && job.lastLba !== null && (
            <span>
              sectors {job.firstLba.toLocaleString()}–{job.lastLba.toLocaleString()}
            </span>
          )}
          <span>
            started {when(job.startedAt, now)} {origin(job)}
          </span>
        </div>
        {blocked !== null && <div className={classes.blocked}>Waits: {blocked}</div>}
        {job.asleep && (
          <div className={classes.note}>
            <IconZzz size={14} aria-hidden /> The disk sleeps and isn&rsquo;t woken to be read
            {job.readAt === null ? '' : `; last read ${when(job.readAt, now)}`}. The result shows
            when it wakes.
          </div>
        )}
      </div>
    </li>
  )
}

/** Every running job (and paused scrub or long pass), or nothing at all when none runs. */
export function RunningNow({ jobs, now }: { jobs: Job[]; now: number }) {
  if (jobs.length === 0) return null
  return (
    <Section title="Running now">
      <ul className={classes.jobs}>
        {jobs.map((j) => (
          <JobRow
            key={`${j.kind}-${String(j.deviceId)}-${String(j.filesystemId)}`}
            job={j}
            jobs={jobs}
            now={now}
          />
        ))}
      </ul>
    </Section>
  )
}
