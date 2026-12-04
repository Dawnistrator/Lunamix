import type { Config } from 'tailwindcss';

const config: Config = {
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    borderRadius: {
      DEFAULT: '0px',
      none: '0px',
    },
    boxShadow: {
      none: 'none',
    },
    colors: {
      pitch: '#000000',
      white: '#FFFFFF',
      transparent: 'transparent',
    },
    fontFamily: {
      sans: [
        "'Helvetica Neue'",
        "'Helvetica'",
        "'HelveticaLocal'",
        'Arial',
        'sans-serif',
      ],
    },
    extend: {},
  },
  plugins: [],
};

export default config;
