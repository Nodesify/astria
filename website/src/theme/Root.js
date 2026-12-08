import React from 'react';

// Official extension point: wraps every page, so fonts load site-wide.
// "Tech Startup" pairing from the design system: Space Grotesk for display
// headings, DM Sans for body, JetBrains Mono for code (see src/css/custom.css).
import '@fontsource-variable/space-grotesk';
import '@fontsource-variable/dm-sans';
import '@fontsource-variable/jetbrains-mono';

export default function Root({ children }) {
  return <>{children}</>;
}
