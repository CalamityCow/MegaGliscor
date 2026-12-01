package engine

/**
 * Offline entry point for exercising the state pipeline without connecting to Showdown.
 *
 * Prefers the shared `contract/fixtures` pair (a real protocol log plus the request that
 * followed it) because that is the same input the Rust gates use; the inline JSON below is only
 * a fallback for machines where the fixtures are missing. Run it with
 * `./gradlew runDebugState` from `Kotlin/`.
 */
fun main() {
    // Preferred: exercise the real path with the shared contract fixtures (protocol log + request).
    val fixtureDir = java.io.File("..", "contract/fixtures").canonicalFile
    val requestFile = java.io.File(fixtureDir, "request-mini.json")
    val logFile = java.io.File(fixtureDir, "protocol-mini.txt")
    if (requestFile.isFile && logFile.isFile) {
        println("=== contract/fixtures through the Kotlin -> Rust pipeline ===")
        TestStateSerializer.testRoundTrip(requestFile.readText(), logFile.readText())
        return
    }

    // Fallback: a request with no log. The tracker therefore knows only our side, and the
    // opponent's slots stay unknown until they are seen — expect `complete()` to reject it.
    println("=== ad-hoc request (no protocol log available) ===")
    val json = """{"active":[{"moves":[{"move":"Meteor Beam","id":"meteorbeam","pp":16,"maxpp":16,"target":"normal","disabled":false},{"move":"Earth Power","id":"earthpower","pp":16,"maxpp":16,"target":"normal","disabled":false},{"move":"Hurricane","id":"hurricane","pp":15,"maxpp":16,"target":"any","disabled":false},{"move":"Dark Pulse","id":"darkpulse","pp":24,"maxpp":24,"target":"any","disabled":false}],"canTerastallize":"Ground"}],"side":{"name":"megagliscorbot","id":"p1","pokemon":[{"ident":"p1: Iron Jugulis","details":"Iron Jugulis, L77","condition":"271/271","active":true,"stats":{"atk":128,"def":177,"spa":232,"spd":168,"spe":211},"moves":["meteorbeam","earthpower","hurricane","darkpulse"],"baseAbility":"quarkdrive","item":"powerherb","pokeball":"pokeball","ability":"quarkdrive","commanding":false,"reviving":false,"teraType":"Ground","terastallized":""},{"ident":"p1: Armarouge","details":"Armarouge, L80, F","condition":"267/267","active":false,"stats":{"atk":101,"def":206,"spa":246,"spd":174,"spe":166},"moves":["meteorbeam","psyshock","energyball","armorcannon"],"baseAbility":"weakarmor","item":"powerherb","pokeball":"pokeball","ability":"weakarmor","commanding":false,"reviving":false,"teraType":"Grass","terastallized":""},{"ident":"p1: Zamazenta","details":"Zamazenta, L71","condition":"248/248","active":false,"stats":{"atk":212,"def":205,"spa":155,"spd":205,"spe":237},"moves":["stoneedge","bodypress","crunch","irondefense"],"baseAbility":"dauntlessshield","item":"leftovers","pokeball":"pokeball","ability":"dauntlessshield","commanding":false,"reviving":false,"teraType":"Fighting","terastallized":""},{"ident":"p1: Sudowoodo","details":"Sudowoodo, L94, F","condition":"284/284","active":false,"stats":{"atk":241,"def":270,"spa":110,"spd":176,"spe":110},"moves":["suckerpunch","earthquake","headsmash","woodhammer"],"baseAbility":"rockhead","item":"choiceband","pokeball":"pokeball","ability":"rockhead","commanding":false,"reviving":false,"teraType":"Rock","terastallized":""},{"ident":"p1: Hitmonchan","details":"Hitmonchan, L87, M","condition":"229/229","active":false,"stats":{"atk":232,"def":187,"spa":111,"spd":241,"spe":182},"moves":["bulkup","knockoff","poisonjab","drainpunch"],"baseAbility":"ironfist","item":"leftovers","pokeball":"pokeball","ability":"ironfist","commanding":false,"reviving":false,"teraType":"Poison","terastallized":""},{"ident":"p1: Rabsca","details":"Rabsca, L91, M","condition":"284/284","active":false,"stats":{"atk":96,"def":207,"spa":261,"spd":234,"spe":134},"moves":["recover","bugbuzz","psychic","revivalblessing"],"baseAbility":"synchronize","item":"heavydutyboots","pokeball":"pokeball","ability":"synchronize","commanding":false,"reviving":false,"teraType":"Steel","terastallized":""}]},"rqid":4}"""
    TestStateSerializer.testRoundTrip(json)
}
