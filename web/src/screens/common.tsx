import { Button } from '@mantine/core'
import { IconPlayerPlay, IconPlayerStop } from '@tabler/icons-react'

import type { FilesystemSummary } from '../api/generated/api'
import { useAction } from '../api/hooks'

export function ScrubButton({ fs, size = 'xs' }: { fs: FilesystemSummary; size?: 'xs' | 'sm' }) {
  const start = useAction('scrub.start', `Scrubbing ${fs.label || fs.mountpoint}`)
  const cancel = useAction('scrub.cancel', 'Scrub canceled')
  if (fs.scrub?.status === 'running')
    return (
      <Button
        size={size}
        variant="default"
        leftSection={<IconPlayerStop size={14} />}
        loading={cancel.isPending}
        onClick={() => {
          cancel.mutate({ id: fs.id })
        }}
      >
        Cancel
      </Button>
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
