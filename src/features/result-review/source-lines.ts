interface Node { type: string; tagName?: string; properties?: Record<string, unknown>; children?: Node[]; position?: { start: { line: number }; end: { line: number } } }

const BLOCKS = new Set(["p", "h1", "h2", "h3", "h4", "h5", "h6", "li", "pre", "table"]);

function mark(node: Node, parent?: Node) {
  // The generated footnote list repeats definitions out of document order.
  if (node.properties && "dataFootnotes" in node.properties) return;
  // A list item is the unit, so its own paragraphs are not separate blocks.
  if (node.type === "element" && node.position && BLOCKS.has(node.tagName!) && !(node.tagName === "p" && parent?.tagName === "li"))
    node.properties = { ...node.properties, dataSourceStart: node.position.start.line, dataSourceEnd: node.position.end.line };
  for (const child of node.children ?? []) mark(child, node);
}

/** Rehype plugin: marks blocks with the source lines they came from. Raw HTML has no element, so it stays unmarked. */
export const rehypeSourceLines = () => (tree: unknown) => mark(tree as Node);
export const sourceLinePlugins = [rehypeSourceLines];
