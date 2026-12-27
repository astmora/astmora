import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { defineConfig, loadEnv, type ProxyOptions } from 'vite'

import { installWriteGuard } from './vite-write-guard'
import { createDevTerminalHandler } from './dev-terminal.mjs'
import { handleDesktopScreenshot } from './desktop-screenshot.mjs'

function desktopScreenshotPlugin() {
  const attach = (server: { middlewares: { use: Function } }) => {
    server.middlewares.use((req: any, res: any, next: any) => {
      const path = (req.url ?? '').split('?')[0]
      if (req.method !== 'POST' || path !== '/api/desktop/screenshot') {
        next()
        return
      }
      void handleDesktopScreenshot(req, res)
    })
  }
  return {
    name: 'astmora-desktop-screenshot',
    configureServer: attach,
    configurePreviewServer: attach,
  }
}

function devTerminalPlugin(devTerminal: any) {
  const attach = (server: { httpServer?: any }) => {
    server.httpServer?.on('upgrade', (req: any, socket: any) => {
      const path = (req.url ?? '').split('?')[0]
      if (path === '/api/terminal/ws') {
        void devTerminal.handleUpgrade(req, socket)
      }
    })
    server.httpServer?.once('close', () => {
      devTerminal.closeAll()
    })
  }
  return {
    name: 'astmora-dev-terminal',
    configureServer: attach,
    configurePreviewServer: attach,
  }
}

const root = path.dirname(fileURLToPath(import.meta.url))

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, root, '')
  const remoteFlag = (env.ASTMORA_ALLOW_REMOTE_WRITES ?? process.env.ASTMORA_ALLOW_REMOTE_WRITES ?? '')
    .trim()
    .toLowerCase()
  const allowRemoteWrites = remoteFlag === 'true' || remoteFlag === '1'
  const upstreamTarget =
    (env.SERVER_CORE_TARGET ?? process.env.SERVER_CORE_TARGET ?? 'http://127.0.0.1:8000').trim() ||
    'http://127.0.0.1:8000'
  const devPort = Number(env.ASTMORA_APP_PORT ?? process.env.ASTMORA_APP_PORT ?? 3000) || 3000
  const devTerminal = createDevTerminalHandler({
    target: upstreamTarget,
    appRoot: root,
    allowRemoteWrites,
  })
  const apiProxy: ProxyOptions = {
    target: upstreamTarget,
    ws: true,
    async bypass(req, res) {
      const path = (req.url ?? '').split('?')[0]
      if (path !== '/api/terminal/ws' && !path.startsWith('/api/terminal/sessions')) {
        return undefined
      }
      if (await devTerminal.upstreamSupportsTerminal()) {
        return undefined
      }
      if (res) {
        await devTerminal.handleHttp(req, res)
        return req.url
      }
      return req.url
    },
    configure(proxy) {
      installWriteGuard(proxy, {
        token: env.ASTMORA_WRITE_TOKEN_SECRET || process.env.ASTMORA_WRITE_TOKEN_SECRET,
        repositoryRoot: root,
        allowRemoteWrites,
      })
    },
  }

  return {
    plugins: [react(), tailwindcss(), desktopScreenshotPlugin(), devTerminalPlugin(devTerminal)],
    resolve: {
      alias: { '@': path.resolve(root, 'src') },
    },
    server: {
      host: '0.0.0.0',
      port: devPort,
      strictPort: true,
      allowedHosts: process.env.VITE_ALLOWED_HOSTS
        ? process.env.VITE_ALLOWED_HOSTS.split(',').map((h) => h.trim()).filter(Boolean)
        : undefined,
      watch: {
        ignored: [
          '**/android/**',
          '**/dist/**',
          '**/.gradle/**',
          '**/.kotlin/**',
          '**/__pycache__/**',
        ],
      },
      proxy: {
        '/api': apiProxy,
        '/health': {
          target: upstreamTarget,
        },
        '/install': {
          target: upstreamTarget,
        },
        '/s/': {
          target: upstreamTarget,
        },
        '/dav': {
          target: upstreamTarget,
        },
        '/ws': {
          target: upstreamTarget,
          ws: true,
        },
      },
    },
    preview: {
      host: '0.0.0.0',
      port: 3001,
      strictPort: true,
      allowedHosts: process.env.VITE_ALLOWED_HOSTS
        ? process.env.VITE_ALLOWED_HOSTS.split(',').map((h) => h.trim()).filter(Boolean)
        : undefined,
      proxy: {
        '/api': apiProxy,
        '/health': {
          target: upstreamTarget,
        },
        '/install': {
          target: upstreamTarget,
        },
        '/s/': {
          target: upstreamTarget,
        },
        '/dav': {
          target: upstreamTarget,
        },
        '/ws': {
          target: upstreamTarget,
          ws: true,
        },
      },
    },
    build: {
      sourcemap: false,
      rolldownOptions: {
        input: {
          main: path.resolve(root, 'index.html'),
          pet: path.resolve(root, 'pet.html'),
        },
        output: {
          codeSplitting: {
            groups: [
              { name: 'vendor-react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/, priority: 30 },
              { name: 'vendor-tanstack', test: /node_modules[\\/]@tanstack[\\/]/, priority: 25 },
              { name: 'vendor-xterm', test: /node_modules[\\/]@xterm[\\/]/, priority: 25 },
              { name: 'vendor-three', test: /node_modules[\\/]three[\\/]/, priority: 25 },
              { name: 'vendor-markdown-ui', test: /node_modules[\\/](reachat|reablocks|reaviz|react-markdown|remark-|rehype-|refractor|prism|katex|d3-|motion|framer-motion)[\\/]/, priority: 20 },
              { name: 'vendor-radix-icons', test: /node_modules[\\/](@radix-ui|lucide-react|cmdk)[\\/]/, priority: 15 },
            ],
          },
        },
      },
    },
  }
})
