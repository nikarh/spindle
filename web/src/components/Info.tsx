// A small trigger (an ⓘ by default) whose popover explains or details something that isn't the screen's focus.

import { Popover } from '@mantine/core'
import { useWindowEvent } from '@mantine/hooks'
import { useRef, useState, type PointerEvent, type ReactNode } from 'react'

import { cx } from '../lib/cx'
import classes from './Info.module.css'

/** Opens on hover or keyboard focus, and stays open on a click or tap until a click outside or Esc. The trigger is
 * small but has a 44px hit area. */
export function Info({
  label,
  children,
  trigger = 'ⓘ',
  className,
  width = 340,
}: {
  /** What it is about, for screen readers: "About Backblaze’s data". */
  label: string
  children: ReactNode
  /** What to press: the ⓘ unless given. */
  trigger?: ReactNode
  className?: string
  width?: number
}) {
  const [pinned, setPinned] = useState(false)
  const [hovered, setHovered] = useState(false)
  const [focused, setFocused] = useState(false)
  const dropdown = useRef<HTMLDivElement>(null)
  const close = () => {
    setPinned(false)
    setHovered(false)
    setFocused(false)
  }
  // Only a mouse hovers: a tap fires pointer events too, and must only toggle.
  const hover = (on: boolean) => (e: PointerEvent) => {
    if (e.pointerType === 'mouse') setHovered(on)
  }
  const opened = pinned || hovered || focused
  // Mantine closes on Esc only with focus in the dropdown; here focus is on the trigger, or nowhere after a tap.
  useWindowEvent('keydown', (e) => {
    if (opened && e.key === 'Escape') close()
  })
  return (
    <Popover
      opened={opened}
      onDismiss={close}
      position="bottom-start"
      width={width}
      shadow="md"
      withArrow
      trapFocus={false}
      returnFocus={false}
    >
      <Popover.Target>
        <button
          type="button"
          className={cx(trigger === 'ⓘ' ? classes.info : classes.trigger, className)}
          aria-label={trigger === 'ⓘ' ? label : undefined}
          aria-expanded={opened}
          onClick={() => {
            setPinned(!pinned)
          }}
          onPointerEnter={hover(true)}
          onPointerLeave={hover(false)}
          onFocus={(e) => {
            if (e.currentTarget.matches(':focus-visible')) setFocused(true)
          }}
          onBlur={(e) => {
            // Tabbing into the popover's links keeps it open.
            const to = e.relatedTarget
            const inside = to instanceof Node && (dropdown.current?.contains(to) ?? false)
            if (!inside) setFocused(false)
          }}
        >
          {trigger}
        </button>
      </Popover.Target>
      <Popover.Dropdown
        ref={dropdown}
        aria-label={label}
        onBlur={(e) => {
          const to = e.relatedTarget
          if (!(to instanceof Node && e.currentTarget.contains(to))) setFocused(false)
        }}
        className={classes.text}
        onPointerEnter={hover(true)}
        onPointerLeave={hover(false)}
      >
        {children}
      </Popover.Dropdown>
    </Popover>
  )
}
