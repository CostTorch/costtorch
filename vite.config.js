import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// A public source offer for this build. Never embed credentials.
const sourceUrl = process.env.VITE_COSTTORCH_SOURCE_URL || 'https://github.com/CostTorch/costtorch'
if (sourceUrl) {
  const url = URL.parse(sourceUrl)
  if (!url || url.protocol !== 'https:' || url.username || url.password || url.search || url.hash) {
    throw new Error('VITE_COSTTORCH_SOURCE_URL must be an HTTPS URL without credentials, query or fragment')
  }
}

export default defineConfig({
  define: { 'import.meta.env.VITE_COSTTORCH_SOURCE_URL': JSON.stringify(sourceUrl) },
  root: 'frontend',
  plugins: [react(), tailwindcss()],
  build: {
    outDir: '../ui',
    emptyOutDir: true,
    // Preserve dependency license texts alongside the embedded JS and CSS.
    license: { fileName: 'third-party-licenses.txt' },
    chunkSizeWarningLimit: 1000,
    rollupOptions: {
      output: {
        entryFileNames: 'js/app.js',
        chunkFileNames: 'js/[name].js',
        assetFileNames: (assetInfo) => {
          if (assetInfo.name?.endsWith('.css')) return 'css/app.css'
          return 'assets/[name][extname]'
        },
      },
    },
  },
  server: {
    port: 5173,
    strictPort: true,
    proxy: {
      '/api': 'http://127.0.0.1:8080',
    },
  },
})
