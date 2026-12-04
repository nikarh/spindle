import { Button, Modal, type ButtonProps } from '@mantine/core'
import { useState, type ReactNode } from 'react'

import classes from './ui.module.css'

/** A button whose action can't be undone: it asks first, saying what is lost. */
export function ConfirmButton({
  title,
  children,
  confirm,
  onConfirm,
  label,
  ...button
}: ButtonProps & {
  /** The question: "Cancel the scrub of data?" */
  title: string
  /** What happens, what is lost. */
  children: ReactNode
  /** The confirming button's label. */
  confirm: string
  onConfirm: () => void
  label: ReactNode
}) {
  const [asking, setAsking] = useState(false)
  return (
    <>
      <Button
        {...button}
        onClick={() => {
          setAsking(true)
        }}
      >
        {label}
      </Button>
      {asking && (
        <Modal
          opened
          onClose={() => {
            setAsking(false)
          }}
          title={title}
          removeScrollProps={{ removeScrollBar: false }}
        >
          <div className={classes.confirmText}>{children}</div>
          <div className={classes.confirmActions}>
            <Button
              variant="default"
              onClick={() => {
                setAsking(false)
              }}
            >
              Keep it
            </Button>
            <Button
              color="red"
              onClick={() => {
                setAsking(false)
                onConfirm()
              }}
            >
              {confirm}
            </Button>
          </div>
        </Modal>
      )}
    </>
  )
}
