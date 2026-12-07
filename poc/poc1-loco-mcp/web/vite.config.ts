import { defineConfig } from 'vite';

export default defineConfig({
  build: {
    outDir: '../crates/rdg-app/assets/web',
    emptyOutDir: true,
  },
  server: {
    // 开发回路：Vite 热更新 + /api、/foliate、/vendor 反代到生产容器
    proxy: {
      '/api': 'http://lan-linux:8791',
      '/foliate': 'http://lan-linux:8791',
      '/vendor': 'http://lan-linux:8791',
    },
  },
});
