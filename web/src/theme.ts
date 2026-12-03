import { createTheme, type MantineColorsTuple } from '@mantine/core'

// Oxide: the one accent, for what's actionable and for the data's own line. Health has its own colors (styles.css),
// never this one.
const oxide: MantineColorsTuple = [
  '#e3fbf8',
  '#c4f1ec',
  '#92e3db',
  '#5fd3c9',
  '#38c4b9',
  '#20b0a5',
  '#138e86',
  '#0f716b',
  '#0b5551',
  '#073a37',
]

// Slate: cool near-blacks for the dark scheme (Mantine reads text from [0], surfaces from [6]..[8]).
const dark: MantineColorsTuple = [
  '#e6e9ee',
  '#bfc5cf',
  '#8a929f',
  '#5f6774',
  '#414853',
  '#2d333c',
  '#1f242b',
  '#171b21',
  '#111419',
  '#0b0d11',
]

export const theme = createTheme({
  primaryColor: 'oxide',
  primaryShade: { light: 7, dark: 4 },
  colors: { oxide, dark },
  autoContrast: true,
  luminanceThreshold: 0.35,
  fontFamily: "'IBM Plex Sans Variable', ui-sans-serif, system-ui, sans-serif",
  fontFamilyMonospace: "'JetBrains Mono Variable', ui-monospace, monospace",
  headings: {
    fontFamily: "'IBM Plex Sans Variable', ui-sans-serif, system-ui, sans-serif",
    fontWeight: '620',
  },
  defaultRadius: 'sm',
  radius: { xs: '3px', sm: '5px', md: '8px', lg: '12px', xl: '18px' },
  cursorType: 'pointer',
  focusRing: 'auto',
  components: {
    Button: { defaultProps: { fw: 600, autoContrast: true } },
    ActionIcon: { defaultProps: { variant: 'subtle', color: 'gray' } },
    Badge: { defaultProps: { radius: 'xs', variant: 'light' } },
    Modal: {
      defaultProps: { removeScrollProps: { removeScrollBar: false }, radius: 'md', centered: true },
    },
    Drawer: { defaultProps: { removeScrollProps: { removeScrollBar: false } } },
    Combobox: { defaultProps: { floatingStrategy: 'fixed' } },
    Notification: { defaultProps: { radius: 'md' }, classNames: { root: 'app-notification' } },
  },
})
