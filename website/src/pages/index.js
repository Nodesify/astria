import React, {useEffect, useState} from 'react';
import Head from '@docusaurus/Head';
import Link from '@docusaurus/Link';
import useDocusaurusContext from '@docusaurus/useDocusaurusContext';
import Layout from '@theme/Layout';
import ChangeGraph from '../components/ChangeGraph';
import styles from './index.module.css';

const workflows = [
  {
    title: 'Review a staged diff',
    description: 'Compare HEAD with the Git index in memory.',
    command: 'astria risk --staged',
    to: '/docs/getting-started#review-staged-changes',
  },
  {
    title: 'Explore a repository · Next',
    description: 'Find a symbol and copy its source context.',
    command: 'astria explore .',
    to: '/docs/next/getting-started#open-explorer',
  },
  {
    title: 'Connect a coding agent · Next',
    description: 'Choose agents and preview configuration changes.',
    command: 'astria setup --interactive',
    to: '/docs/next/getting-started#connect-a-coding-agent',
  },
  {
    title: 'Inspect a graph',
    description: 'Check the stored graph for inconsistencies.',
    command: 'astria doctor --integrity',
    to: '/docs/reference/troubleshooting',
  },
];

function Arrow() {
  return (
    <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" aria-hidden="true">
      <path d="M3 12h17m-7-7 7 7-7 7" />
    </svg>
  );
}

function InstallCommand() {
  const command = 'npm install -g @nodesify/astria';
  const [message, setMessage] = useState('');

  useEffect(() => {
    if (!message) return;
    const timer = setTimeout(() => setMessage(''), 2500);
    return () => clearTimeout(timer);
  }, [message]);

  async function copy() {
    try {
      await navigator.clipboard.writeText(command);
      setMessage('Copied');
    } catch {
      setMessage('Select the command to copy it manually');
    }
  }

  return (
    <div className={styles.install}>
      <code>{command}</code>
      <button type="button" onClick={copy} aria-label="Copy install command" title="Copy install command">
        <svg width="17" height="17" viewBox="0 0 20 20" fill="none" stroke="currentColor" strokeWidth="1.5" aria-hidden="true">
          <rect x="7" y="7" width="10" height="10" rx="2" />
          <path d="M12 5V4a2 2 0 0 0-2-2H4a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h1" />
        </svg>
      </button>
      <span role="status">{message}</span>
    </div>
  );
}

function Hero() {
  const {siteConfig} = useDocusaurusContext();
  return (
    <section className={styles.hero} data-enter="" aria-labelledby="hero-title">
      <div className={styles.intro}>
        <Link to="/docs/intro#about-the-graphify-name" className={styles.notice}>
          <span>v{siteConfig.customFields.productVersion}</span>
          Formerly @nodesify/graphify
          <Arrow />
        </Link>
        <h1 id="hero-title">Code review for staged changes</h1>
        <p>
          Astria traces your Git diff to callers and tests worth checking.
          Run it locally without an API key or a saved graph.
        </p>
        <div className={styles.actions}>
          <Link className={styles.primary} to="/docs/getting-started">
            Get started <Arrow />
          </Link>
          <InstallCommand />
        </div>
      </div>
      <ChangeGraph />
    </section>
  );
}

function CommandDirectory() {
  return (
    <section className={styles.directory} aria-labelledby="commands">
      <div className={styles.heading}>
        <h2 id="commands">Choose a command</h2>
        <Link to="/docs/reference/cli">CLI reference <Arrow /></Link>
      </div>
      <ul>
        {workflows.map(({title, description, command, to}) => (
          <li key={command}>
            <Link to={to} className={styles.row}>
              <span>{title}</span>
              <span>{description}</span>
              <code>{command}</code>
              <Arrow />
            </Link>
          </li>
        ))}
      </ul>
    </section>
  );
}

export default function Home() {
  return (
    <Layout
      title="Local code review for Git changes"
      description="Review a staged Git diff locally, trace callers and find related tests with Astria, formerly @nodesify/graphify.">
      <Head>
        <html data-type="software" data-radius="sharp" data-buttons="tonal" />
        <meta name="page-type" content="software" />
        <meta name="site-kind" content="software" />
      </Head>
      <main className={styles.home}>
        <Hero />
        <CommandDirectory />
      </main>
    </Layout>
  );
}
