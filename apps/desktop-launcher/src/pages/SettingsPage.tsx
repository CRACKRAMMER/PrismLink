import React from "react";
import { UnifiedSettingsCenter, type UnifiedSettingsCenterProps } from "@prismlink/ui";

export const SettingsPage: React.FC<UnifiedSettingsCenterProps> = (props) => (
  <div className="pl-main-pad pl-view-enter">
    <UnifiedSettingsCenter {...props} />
  </div>
);

export default SettingsPage;
