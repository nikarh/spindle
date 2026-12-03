import { Button, Group } from '@mantine/core'
import { IconPlayerPause, IconPlayerPlay, IconPlayerStop } from '@tabler/icons-react'

import type { FilesystemSummary } from '../api/generated/api'
import { useAction } from '../api/hooks'

/** Start, pause, resume or cancel the scrub of a filesystem, as fits its latest scrub. */
export function ScrubButton({ fs, size = 'xs' }: { fs: FilesystemSummary; size?: 'xs' | 'sm' }) {
  const name = fs.label || fs.mountpoint
  const start = useAction('scrub.start', `Scrubbing ${name}`)
  const pause = useAction('scrub.pause', 'Scrub paused')
  const resume = useAction('scrub.resume', `Scrubbing ${name} again`)
  const cancel = useAction('scrub.cancel', 'Scrub canceled')
  const status = fs.scrub?.status
  const cancelButton = (
    <Button
      size={size}
      variant="subtle"
      color="gray"
      leftSection={<IconPlayerStop size={14} />}
      loading={cancel.isPending}
      onClick={() => {
        cancel.mutate({ id: fs.id })
      }}
    >
      Cancel
    </Button>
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
      <Group gap={4} wrap="nowrap">
        <Button
          size={size}
          variant="light"
          color="oxide"
          leftSection={<IconPlayerPlay size={14} />}
          loading={resume.isPending}
          disabled={!fs.present || fs.mountpoint === ''}
          onClick={() => {
            resume.mutate({ id: fs.id })
          }}
        >
          Resume
        </Button>
        {cancelButton}
      </Group>
    )
  return (
    <Button
      size={size}
      variant="light"
      color="oxide"
      leftSection={<IconPlayerPlay size={14} />}
      loading={start.isPending}
      disabled={!fs.present || fs.mountpoint === ''}
      onClick={() => {
        start.mutate({ id: fs.id })
      }}
    >
      Scrub now
    </Button>
  )
}
