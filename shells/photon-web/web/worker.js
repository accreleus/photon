// A thread of the browser build (#23): core's player and the other worker threads
// (`core::thread`, wasm_thread) run here, over the page's shared memory. A real same-origin file,
// because the /play policy allows neither `blob:` workers nor `eval`. @GLUE@ is filled in by
// scripts/web/build-play.sh.
import init, { wasm_thread_entry_point } from "@GLUE@";

self.onmessage = (event) => {
  const [module, memory, work] = event.data;
  init({ module_or_path: module, memory })
    .then(() => {
      wasm_thread_entry_point(work);
      close();
    })
    .catch((error) => {
      console.error("photon-web: a worker thread could not start", error);
      setTimeout(() => { throw error; });
    });
};
