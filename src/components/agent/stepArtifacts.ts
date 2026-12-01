import type { ArtifactDescriptor } from "../../types/artifact";
import { normalizeArtifact, normalizeArtifactList } from "../../utils/artifact";
import { asRecord } from "./format";
import type { AgentStepItem } from "./types";

function jsonRecord(value: unknown): Record<string, unknown> {
    if (typeof value !== "string") return asRecord(value);
    try {
        return asRecord(JSON.parse(value));
    } catch {
        return {};
    }
}

function registersArtifact(tool: unknown, action: unknown, params: unknown): boolean {
    if (typeof tool !== "string") return false;
    const name = tool.toLowerCase();
    if (name === "create_document") return true;
    if (name !== "artifact_manager" && name !== "artifact_store") return false;
    const operation = !action || action === tool ? jsonRecord(params).action || "create_document" : action;
    return ["create_document", "save_artifact", "write_document", "register_file", "register_workspace_file"]
        .some(allowed => allowed === operation);
}

function artifactReceipt(value: unknown): ArtifactDescriptor[] {
    const receipt = jsonRecord(value);
    if (typeof receipt.artifact_id !== "string" || !receipt.artifact_id.trim()
        || typeof receipt.canonical_path !== "string" || !receipt.canonical_path.trim()
        || (receipt.status && receipt.status !== "ready")) return [];
    return [normalizeArtifact(receipt)];
}

function artifactView(value: unknown): ArtifactDescriptor[] {
    const view = asRecord(value);
    return view.kind === "registered_artifact" ? artifactReceipt(view.artifact) : [];
}

export function registeredStepArtifacts(step: AgentStepItem): ArtifactDescriptor[] {
    if (step.status !== "succeeded" && step.status !== "failed") return [];
    const receipts = asRecord(step.view).tool_views;
    if (Array.isArray(receipts)) {
        return receipts.flatMap((item) => {
            const receipt = asRecord(item);
            return receipt.success === true ? artifactView(receipt.view) : [];
        });
    }
    if (step.status !== "succeeded") return [];
    if (step.view?.kind === "registered_artifact") return artifactView(step.view);
    // Older standalone calls stored the receipt as JSON in the output only.
    return registersArtifact(step.tool, step.action, step.rawParams ?? step.params)
        ? artifactReceipt(step.rawResult ?? step.result) : [];
}

/** Old pipelines stored registration receipts in the aggregate output. These
 * references must match the current session's ledger before becoming cards. */
export function legacyPipelineArtifactReferences(step: AgentStepItem): ArtifactDescriptor[] {
    if (step.status !== "succeeded") return [];
    const commands = jsonRecord(step.rawParams ?? step.params).commands;
    const output = step.rawResult ?? step.result;
    if (!Array.isArray(commands) || typeof output !== "string") return [];

    const registrationPositions = new Set<number>();
    commands.forEach((command, index) => {
        const { tool, action, args, params, command: nested } = asRecord(command);
        if (registersArtifact(tool ?? step.tool, action, args ?? params ?? nested ?? command)) {
            registrationPositions.add(index + 1);
        }
    });
    if (!registrationPositions.size || registeredStepArtifacts(step).length > 0) return [];

    const markers = [...output.matchAll(/^\[Step (\d+) Result\]:[ \t]*/gm)];
    const counts = new Map<number, number>();
    for (const marker of markers) {
        const position = Number(marker[1]);
        counts.set(position, (counts.get(position) ?? 0) + 1);
    }
    return markers.flatMap((marker, index) => {
        const position = Number(marker[1]);
        if (!registrationPositions.has(position) || counts.get(position) !== 1) return [];
        const start = marker.index + marker[0].length;
        return artifactReceipt(output.slice(start, markers[index + 1]?.index));
    });
}

export function mergeRunArtifacts(inputs: ArtifactDescriptor[]): ArtifactDescriptor[] {
    const artifacts = normalizeArtifactList(inputs);
    const registeredPaths = new Set(artifacts.filter(artifact => artifact.artifactId).map(artifact => artifact.localPath));
    return artifacts.filter(artifact => artifact.artifactId || !artifact.localPath || !registeredPaths.has(artifact.localPath));
}
