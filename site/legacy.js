// Preserve old demo bookmarks and invitations without sending fragments to the server.
if (/^#(?:demo|guest|agent|(?:invite|agent|agent-files)=[a-f0-9]{64})$/.test(location.hash)) {
  location.replace("playground/" + location.hash);
}
