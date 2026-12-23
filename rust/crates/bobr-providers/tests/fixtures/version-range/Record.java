import org.jkiss.dbeaver.registry.maven.versioning.*;

/** Prints what the real VersionRange says about every specification. */
public class Record {
    public static void main(String[] args) {
        String[] specs = {
            "1.0", "[1.0]", "[1.0,2.0]", "[1.0,2.0)", "(1.0,2.0]", "(1.0,2.0)", "[1.0,)", "(1.0,)",
            "(,2.0]", "(,2.0)", "(,)", "[,]", "[]", "()", "(1.0)", "[1.0)", "[1.0,1.0]", "[2.0,1.0]",
            "[1.0,1]", "(,1.0],[1.2,)", "(,1.5),(1.5,)", "[1,2],[3,4]", "[1,3],[2,4]", "[1,),[2,3]",
            "[1,2],(,3]", "[1,2]3", "[1,2],3", "[1,2", "1,2]", "1.0,2.0", "[1.0, 2.0 ]", " [1.0,2.0]",
            "[1.0,2.0] ", "[1.0,2.0],", "[1.0,2.0], [3.0,)", "[1.0-rc1,1.0]", "[1,2,3]", "[,1.0)", "",
        };
        String[] versions = {"0.9", "1", "1.0-rc1", "1.0", "1.0.1", "1.2", "1.5", "2.0-SNAPSHOT", "2.0", "2.5", "3.0", "4.1"};
        for (String spec : specs) {
            StringBuilder line = new StringBuilder(spec).append('\t');
            try {
                VersionRange range = VersionRange.createFromVersionSpec(spec);
                line.append(range.getRecommendedVersion() == null ? "-" : range.getRecommendedVersion().toString()).append('\t');
                for (String version : versions) {
                    line.append(range.containsVersion(new DefaultArtifactVersion(version)) ? version + " " : "");
                }
            } catch (Exception e) {
                line.append("error\t");
            }
            System.out.println(line);
        }
    }
}
