import { brandOf, logoUrl } from "../agentLogos";
import { agentColor } from "../lineage";

/** An agent's brand logo (its full name on hover); unknown agents get an initial. */
export default function AgentLogo({ agent, size = 18, label }: { agent: string; size?: number; label?: string }) {
  const b = brandOf(agent);
  const title = label ?? agent;
  if (b) return <img className="agent-logo" src={logoUrl(b)} alt={title} title={title} width={size} height={size} />;
  return (
    <span className="agent-logo initial" title={title} style={{ width: size, height: size, fontSize: size * 0.58, background: agentColor(agent) }}>
      {agent.trim().charAt(0).toUpperCase() || "?"}
    </span>
  );
}
