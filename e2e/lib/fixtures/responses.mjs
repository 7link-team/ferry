/** Loopback streaming model replies for exercising the real Codex CLI without credentials. */
import { once } from 'node:events';
import { createServer } from 'node:http';

export async function responsesEndpoint(record) {
  const calls = [];
  const server = createServer(async (incoming, outgoing) => {
    if (incoming.method !== 'POST' || incoming.url !== '/v1/responses') {
      outgoing.writeHead(404).end();
      return;
    }
    let body;
    try {
      const chunks = [];
      for await (const chunk of incoming) chunks.push(chunk);
      body = JSON.parse(Buffer.concat(chunks));
    } catch {
      outgoing.writeHead(400).end();
      return;
    }
    calls.push(record(body));
    const id = `resp_fixture_${calls.length}`;
    const item = { id: `msg_fixture_${calls.length}`, type: 'message', role: 'assistant', status: 'completed', content: [{ type: 'output_text', text: 'ok', annotations: [] }] };
    const response = { id, object: 'response', model: body.model, output: [item], status: 'completed', usage: { input_tokens: 1, output_tokens: 1, total_tokens: 2, input_tokens_details: { cached_tokens: 0 }, output_tokens_details: { reasoning_tokens: 0 } } };
    outgoing.writeHead(200, { 'Content-Type': 'text/event-stream' });
    for (const event of [
      { type: 'response.created', response: { ...response, status: 'in_progress', output: [] } },
      { type: 'response.output_item.added', output_index: 0, item: { ...item, status: 'in_progress', content: [] } },
      { type: 'response.output_text.delta', output_index: 0, content_index: 0, item_id: item.id, delta: 'ok' },
      { type: 'response.output_item.done', output_index: 0, item },
      { type: 'response.completed', response },
    ]) outgoing.write(`event: ${event.type}\ndata: ${JSON.stringify(event)}\n\n`);
    outgoing.end();
  });
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  return {
    calls,
    baseUrl: `http://127.0.0.1:${server.address().port}/v1`,
    close() {
      return new Promise((done, fail) => {
        server.close(error => error ? fail(error) : done());
        server.closeAllConnections();
      });
    },
  };
}
