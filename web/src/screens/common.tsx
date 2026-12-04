import { Button, Group } from '@mantine/core'
import { IconPlayerPause, IconPlayerPlay, IconPlayerStop } from '@tabler/icons-react'

import type { FilesystemSummary } from '../api/generated/api'
import { useAction, useOverview } from '../api/hooks'
import { ConfirmButton } from '../components/Confirm'
import { capitalize, overlap } from '../lib/jobs'
import classes from './screens.module.css'

/** Start, pause, resume or cancel the scrub of a filesystem, as fits its latest scrub. Start and resume are off,
 * with the reason shown, while a long job runs on one of its disks. */
export function ScrubButton({ fs, size = 'xs' }: { fs: FilesystemSummary; size?: 'xs' | 'sm' }) {
  const name = fs.label || fs.mountpoint
  const start = useAction('scrub.start', `Scrubbing ${name}`)
  const pause = useAction('scrub.pause', 'Scrub paused')
  const resume = useAction('scrub.resume', `Scrubbing ${name} again`)
  const cancel = useAction('scrub.cancel', 'Scrub canceled')
  const overview = useOverview()
  const status = fs.scrub?.status
  const disks = fs.members.flatMap((m) => (m.deviceId === null ? [] : [m.deviceId]))
  const blocked = status === 'running' ? null : overlap(overview.data?.jobs, disks)
  const cancelButton = (
    <ConfirmButton
      size={size}
      variant="subtle"
      color="gray"
      leftSection={<IconPlayerStop size={14} />}
      loading={cancel.isPending}
      label="Cancel"
      title={`Cancel the scrub of ${name}?`}
      confirm="Cancel the scrub"
      onConfirm={() => {
        cancel.mutate({ id: fs.id })
      }}
    >
      <p>
        It stops for good: the next scrub reads everything again from the start, and this one
        doesn&rsquo;t count as a scrub.
      </p>
      {status === 'running' && fs.scrub?.origin !== 'external' && (
        <p>Pause keeps its place instead.</p>
      )}
    </ConfirmButton>
  )
  const reason = blocked !== null && (
    <div className={classes.blocked}>Can&rsquo;t start now: {blocked}</div>
  )
  if (status === 'running')
    return (
      <Group gap={4} wrap="nowrap">
        {fs.scrub?.origin !== 'external' && (
          <Button
            size={size}
            variant="default"
            leftSection={<IconPlayerPause size={14} />}
            loading={pause.isPending}
            onClick={() => {
              pause.mutate({ id: fs.id })
            }}
          >
            Pause
          </Button>
        )}
        {cancelButton}
      </Group>
    )
  if (status === 'paused')
    return (
      <div className={classes.buttonStack}>
        <Group gap={4} wrap="nowrap">
          <Button
            size={size}
            variant="light"
            color="oxide"
            leftSection={<IconPlayerPlay size={14} />}
            loading={resume.isPending}
            disabled={!fs.present || fs.mountpoint === '' || blocked !== null}
            title={blocked === null ? undefined : capitalize(blocked)}
            onClick={() => {
              resume.mutate({ id: fs.id })
            }}
          >
            Resume
          </Button>
          {cancelButton}
        </Group>
        {reason}
      </div>
    )
  return (
    <div className={classes.buttonStack}>
      <Button
        size={size}
        variant="light"
        color="oxide"
        leftSection={<IconPlayerPlay size={14} />}
        loading={start.isPending}
        disabled={!fs.present || fs.mountpoint === '' || blocked !== null}
        title={blocked === null ? undefined : capitalize(blocked)}
        onClick={() => {
          start.mutate({ id: fs.id })
        }}
      >
        Scrub now
      </Button>
      {reason}
    </div>
  )
}
