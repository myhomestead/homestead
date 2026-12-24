import { DataExplorerView } from "./DataExplorerView";

export function CollectionView({ name, parent }: { name: string; parent?: string }) {
  return <DataExplorerView selectedName={name} parentFilter={parent} />;
}
