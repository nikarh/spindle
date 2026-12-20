import {
  CellStyleModule,
  ClientSideRowModelModule,
  ModuleRegistry,
  RowApiModule,
  RowStyleModule,
  TooltipModule,
  themeQuartz,
  type ColDef,
  type GridApi,
  type RowClickedEvent,
} from 'ag-grid-community'
import { Button, Loader, Skeleton, Text } from '@mantine/core'
import { useMediaQuery } from '@mantine/hooks'
import { IconAlertTriangle, IconInbox } from '@tabler/icons-react'
import { AgGridReact } from 'ag-grid-react'
import { useCallback, useEffect, useMemo, useRef, type ReactNode } from 'react'

import classes from './Grid.module.css'

ModuleRegistry.registerModules([
  ClientSideRowModelModule,
  CellStyleModule,
  RowApiModule,
  RowStyleModule,
  TooltipModule,
])

/** The grids follow the page's own colors (CSS variables), in both schemes. The variables pick their value with
 * `light-dark()`, which follows `color-scheme`: the grid inherits the page's instead of setting its own (light). */
const gridTheme = themeQuartz.withParams({
  browserColorScheme: 'inherit',
  backgroundColor: 'var(--surface)',
  foregroundColor: 'var(--ink)',
  headerBackgroundColor: 'var(--surface)',
  headerTextColor: 'var(--ink-faint)',
  headerFontWeight: 650,
  headerFontSize: 12,
  borderColor: 'var(--hairline)',
  rowHoverColor: 'var(--row-hover)',
  accentColor: 'var(--accent)',
  fontFamily: 'inherit',
  fontSize: 13.5,
  rowHeight: 40,
  headerHeight: 38,
  wrapperBorderRadius: 'var(--mantine-radius-md)',
  oddRowBackgroundColor: 'var(--surface)',
  spacing: 7,
  // A tooltip is a plain box under the pointer, without an arrow pointing at the cell.
  tooltipArrowSize: 0,
})
/** On a phone, cells are padded less: every column counts. */
const phoneGridTheme = gridTheme.withParams({ spacing: 4 })

/** What a grid shows when there are no rows: a title, and a hint (why it's empty). */
export interface Empty {
  title: string
  hint?: ReactNode
}

/** Rows shown before the first page is in: as many as a tall window shows. */
const PLACEHOLDER_ROWS = 30

/** How close to the last row loaded the grid may scroll before the next page is asked for. */
const AHEAD = 40

/** A grid of rows that come a page at a time as it scrolls: `rows` are those loaded, and `onEnd` asks for the next page
 * when the grid is scrolled near their end, while `more` says there is one. A spinner at the bottom says a page is
 * loading. Until the first page is in (`rows` undefined), placeholder rows; then the rows, what `empty` says, or the
 * error. It takes the height its parent (a `.fill`
 * screen) has left, and no less than a few rows. */
export function PagedGrid<T>({
  columns,
  rows,
  error,
  more,
  loadingMore,
  moreFailed,
  onEnd,
  onRetry,
  getRowId,
  empty,
  onRowClick,
  clickable,
}: {
  columns: ColDef<T>[]
  rows: T[] | undefined
  /** Why the first page didn't load. */
  error: Error | null
  more: boolean
  loadingMore: boolean
  /** The next page didn't load. */
  moreFailed: boolean
  onEnd: () => void
  onRetry: () => void
  getRowId: (row: T) => string
  empty: Empty
  onRowClick?: (row: T) => void
  /** Whether a row opens something (its pointer says so). */
  clickable?: (row: T) => boolean
}) {
  const api = useRef<GridApi<T> | null>(null)
  // Whether to ask for the next page, as the grid scrolls or its rows change.
  const wants = useRef({ more, loadingMore, moreFailed, loaded: rows !== undefined, onEnd })
  useEffect(() => {
    wants.current = { more, loadingMore, moreFailed, loaded: rows !== undefined, onEnd }
  })
  const check = useCallback(() => {
    const grid = api.current
    const w = wants.current
    if (grid === null || !w.loaded || !w.more || w.loadingMore || w.moreFailed) return
    if (grid.getLastDisplayedRowIndex() >= grid.getDisplayedRowCount() - AHEAD) w.onEnd()
  }, [])
  // Also once a page is in: the grid may still not be full.
  useEffect(check, [check, rows, more, loadingMore])

  const onClick = useCallback(
    (e: RowClickedEvent<T>) => {
      if (e.data !== undefined) onRowClick?.(e.data)
    },
    [onRowClick],
  )

  const defaultColDef = useMemo<ColDef<T>>(
    () => ({ sortable: false, resizable: true, suppressMovable: true }),
    [],
  )
  const getRowStyle = useMemo(
    () =>
      clickable === undefined
        ? undefined
        : (p: { data: T | undefined }) =>
            p.data !== undefined && clickable(p.data) ? { cursor: 'pointer' } : undefined,
    [clickable],
  )

  const phone = useMediaQuery('(max-width: 47.99em)', false, { getInitialValueInEffect: false })
  const firstFailed = rows === undefined && error !== null
  return (
    <div className={classes.grid}>
      <AgGridReact<T>
        theme={phone ? phoneGridTheme : gridTheme}
        columnDefs={columns}
        defaultColDef={defaultColDef}
        rowData={rows ?? []}
        getRowId={(p) => getRowId(p.data)}
        onGridReady={(e) => {
          api.current = e.api
        }}
        onBodyScroll={check}
        onRowClicked={onClick}
        {...(getRowStyle === undefined ? {} : { getRowStyle })}
        suppressCellFocus
        suppressNoRowsOverlay
        // A tooltip shows under the pointer and goes after 10 seconds.
        tooltipAnchor="pointer"
        tooltipPosition="bottom-start"
        tooltipOffset={{ vertical: 18, horizontal: 0 }}
        tooltipHideDelay={10_000}
      />
      {rows === undefined && error === null && (
        <div className={classes.overlay} aria-busy>
          {Array.from({ length: PLACEHOLDER_ROWS }, (_, row) => (
            <div key={row} className={classes.placeholder}>
              {[0, 1, 2].map((col) => (
                <Skeleton
                  key={col}
                  height={9}
                  radius="xl"
                  width={`${String(col === 2 ? 30 + ((row * 17) % 35) : 8 + ((row * 7 + col * 13) % 8))}%`}
                />
              ))}
            </div>
          ))}
        </div>
      )}
      {rows?.length === 0 && (
        <div className={classes.overlay}>
          <div className={classes.message}>
            <IconInbox size={28} stroke={1.5} className={classes.icon} />
            <Text fw={620} fz={15}>
              {empty.title}
            </Text>
            {empty.hint !== undefined && (
              <Text fz={13} c="var(--ink-dim)" maw={360}>
                {empty.hint}
              </Text>
            )}
          </div>
        </div>
      )}
      {firstFailed && (
        <div className={classes.overlay}>
          <div className={classes.message}>
            <IconAlertTriangle size={28} stroke={1.5} color="var(--status-failing)" />
            <Text fw={620} fz={15}>
              Couldn&rsquo;t load this
            </Text>
            <Text fz={13} c="var(--ink-dim)" maw={420} style={{ overflowWrap: 'anywhere' }}>
              {error.message}
            </Text>
            <Button variant="default" size="xs" mt={4} onClick={onRetry}>
              Try again
            </Button>
          </div>
        </div>
      )}
      {rows !== undefined && loadingMore && (
        <div className={classes.more}>
          <Loader size="xs" color="gray" aria-label="Loading more" />
        </div>
      )}
      {rows !== undefined && !loadingMore && moreFailed && (
        <div className={classes.more}>
          <Text fz={12.5} c="var(--ink-dim)">
            Couldn&rsquo;t load more
          </Text>
          <Button variant="default" size="compact-xs" onClick={onEnd}>
            Try again
          </Button>
        </div>
      )}
    </div>
  )
}
