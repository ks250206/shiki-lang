// Install the listener before waiting for module compilation. A message may
// arrive while app.mjs is still fetching the guest.
self.onmessage = async () => {
  try {
    const { sample } = await import("./app.mjs");
    self.postMessage(await sample());
  } catch (error) {
    self.postMessage({ error: error.message });
  }
};
