import { ButtonsSection, FieldsSection } from './controls/ButtonsFields';
import { ChoicesSection, FeedbackSection } from './controls/ChoicesFeedback';
import { NavigationSection } from './controls/NavigationSpecimens';
import { OverlaysSection, StructureSection } from './controls/OverlaysStructure';
import { controlsText } from './text/controls';

export function ControlsSection() {
  return (
    <>
      <ButtonsSection />
      <FieldsSection />
      <ChoicesSection />
      <FeedbackSection />
      <OverlaysSection />
      <StructureSection />
      <NavigationSection />
    </>
  );
}

const ids = ['buttons', 'fields', 'choices', 'feedback', 'overlays', 'structure', 'navigation'] as const;

export const controlsNav: { id: string; en: string; pl: string }[] = ids.map((id) => ({
  id,
  en: controlsText.en.nav[id],
  pl: controlsText.pl.nav[id],
}));
