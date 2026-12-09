import { defineConfig } from 'vite';
import react from '@vitejs/plugin-react';

// Tauri loads this dev server in debug builds (tauri.conf.json devUrl).
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, host: '127.0.0.1' },
  // Tauri's webviews: WebKitGTK on Linux, WebView2 on Windows.
  build: { target: ['es2021', 'safari15', 'chrome105'] },
});
