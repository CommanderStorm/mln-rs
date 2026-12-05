import {
  Building2,
  Clock,
  Compass,
  Hand,
  LocateFixed,
  Navigation,
  Ruler,
  Search,
  Sparkles,
  type LucideIcon,
} from "lucide-react";

const ICONS: Record<string, LucideIcon> = {
  "building-2": Building2,
  clock: Clock,
  compass: Compass,
  hand: Hand,
  "locate-fixed": LocateFixed,
  navigation: Navigation,
  ruler: Ruler,
  search: Search,
  sparkles: Sparkles,
};

export function ShowcaseIcon({
  name,
  className = "size-4",
}: {
  name: string;
  className?: string;
}) {
  const Icon = ICONS[name] ?? Compass;
  return <Icon className={className} strokeWidth={1.75} aria-hidden="true" />;
}
