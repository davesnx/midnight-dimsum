import { serve } from "./fixtures.js";

const server = await serve();
for (const name of ["feed", "light", "reuse", "strict", "long"]) console.log(`${server.origin}/${name}.html`);
