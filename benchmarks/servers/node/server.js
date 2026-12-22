// Node.js + Fastify with the same routes and bodies as the Rust servers.
// Node cluster: one worker per CPU the process may use (taskset limits it),
// so Fastify gets the same CPU budget as the multi-threaded Rust servers.
'use strict';
const cluster = require('node:cluster');
const os = require('node:os');

const HELLO = Buffer.from('Hello from a baseline\n');
const BODY_LIMIT = 4 * 1024 * 1024;
const [host, port] = (process.env.BASELINE_ADDR || '127.0.0.1:8080').split(':');

if (cluster.isPrimary) {
  const n = Number(process.env.BASELINE_WORKERS) || os.availableParallelism();
  for (let i = 0; i < n; i++) cluster.fork();
  const stop = () => { for (const w of Object.values(cluster.workers)) w.kill('SIGTERM'); process.exit(0); };
  process.on('SIGTERM', stop);
  process.on('SIGINT', stop);
} else {
  const app = require('fastify')({ logger: false, bodyLimit: BODY_LIMIT });
  app.addContentTypeParser('application/octet-stream', { parseAs: 'buffer', bodyLimit: BODY_LIMIT },
    (_req, body, done) => done(null, body));
  app.get('/', (_req, reply) => { reply.type('text/plain; charset=utf-8').send(HELLO); });
  app.get('/json', (_req, reply) => {
    reply.type('application/json').send(JSON.stringify({ message: 'Hello, World!', id: 42, ok: true }));
  });
  app.post('/echo', (req, reply) => { reply.type('application/octet-stream').send(req.body); });
  app.setNotFoundHandler((_req, reply) => { reply.code(404).type('text/plain; charset=utf-8').send('Not Found\n'); });
  app.listen({ host, port: Number(port) }).catch((e) => { console.error(e); process.exit(1); });
}
