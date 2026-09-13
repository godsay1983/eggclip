import abilityTest from './Ability.test';
import s3RelayNativeTest from './S3RelayNative.test';

export default function testsuite() {
  abilityTest();
  s3RelayNativeTest();
}
