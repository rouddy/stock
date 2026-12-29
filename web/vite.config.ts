import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// 개발 시 `npm run dev` (5173) → API는 Rocket 서버(8000)로 프록시
export default defineConfig({
  plugins: [react()],
  build: {
    rolldownOptions: {
      input: ['index.html', 'privacy/index.html', 'terms/index.html'],
    },
  },
  server: {
    proxy: { '/api': 'http://127.0.0.1:8000' },
  },
})
